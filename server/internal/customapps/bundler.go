package customapps

import (
	"fmt"
	"path"
	"sort"
	"strings"

	"github.com/evanw/esbuild/pkg/api"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	appruntime "github.com/liamphmurphy/vesper/server/internal/customapps/runtime"
)

// BuiltinPackages returns the pre-bundled fast-tier npm packages available
// without booting a build microVM.
func BuiltinPackages() map[string]string {
	return appruntime.BuiltinPackages()
}

func collectAppCSS(files map[string]string) string {
	var cssOrder []string
	if _, ok := files["styles.css"]; ok {
		cssOrder = append(cssOrder, "styles.css")
	}
	var otherCSS []string
	for name := range files {
		if name != "styles.css" && strings.ToLower(path.Ext(name)) == ".css" {
			otherCSS = append(otherCSS, name)
		}
	}
	sort.Strings(otherCSS)
	cssOrder = append(cssOrder, otherCSS...)
	var cssBuilder strings.Builder
	for i, name := range cssOrder {
		if i > 0 {
			cssBuilder.WriteByte('\n')
		}
		cssBuilder.WriteString(files[name])
	}
	return cssBuilder.String()
}

func uiEntryWrapper(entry string) string {
	return fmt.Sprintf(`import * as React from "react";
import { createRoot } from "react-dom/client";
import * as EntryMod from "./%s";

class __VesperErrorBoundary extends React.Component {
  constructor(props) {
    super(props);
    this.state = { error: null };
  }
  static getDerivedStateFromError(error) {
    return { error };
  }
  componentDidCatch(error) {
    const msg = (error && error.message) || String(error || "Render error");
    try {
      window.parent.postMessage({ channel: "vesper:custom-app", id: "", type: "app-error", payload: { message: msg } }, "*");
    } catch {}
  }
  render() {
    if (this.state.error) {
      return React.createElement(
        "div",
        { style: { padding: "20px", fontFamily: "var(--font-mono, monospace)", fontSize: "13px", color: "#ef4444" } },
        "App render error: " + ((this.state.error && this.state.error.message) || String(this.state.error))
      );
    }
    return this.props.children;
  }
}

const rootEl = document.getElementById("root");
const RootComp = EntryMod.default || EntryMod.App;
if (rootEl && rootEl.childNodes.length === 0 && typeof RootComp === "function") {
  createRoot(rootEl).render(
    React.createElement(__VesperErrorBoundary, null, React.createElement(RootComp, null))
  );
}
`, entry)
}

func Bundle(entry string, files map[string]string) (jsOut string, cssOut string, err error) {
	entry = path.Clean(strings.TrimPrefix(entry, "/"))
	if _, ok := files[entry]; !ok {
		return "", "", apperr.Invalid("manifest", "entry file %q not found", entry)
	}

	cssOut = collectAppCSS(files)
	entryWrapper := uiEntryWrapper(entry)

	plugin := api.Plugin{
		Name: "vesper-custom-app",
		Setup: func(build api.PluginBuild) {
			build.OnResolve(api.OnResolveOptions{Filter: `^__vesper_entry__$`}, func(args api.OnResolveArgs) (api.OnResolveResult, error) {
				return api.OnResolveResult{Path: "__vesper_entry__.tsx", Namespace: "vesper-entry"}, nil
			})
			build.OnLoad(api.OnLoadOptions{Filter: `.*`, Namespace: "vesper-entry"}, func(args api.OnLoadArgs) (api.OnLoadResult, error) {
				return api.OnLoadResult{Contents: &entryWrapper, Loader: api.LoaderTSX}, nil
			})

			build.OnResolve(api.OnResolveOptions{Filter: `^[^./]`}, func(args api.OnResolveArgs) (api.OnResolveResult, error) {
				if args.Path == "@vesper/bridge" {
					return api.OnResolveResult{Path: args.Path, Namespace: "vesper-runtime"}, nil
				}
				if _, sideEffectsFalse, ok := appruntime.ModuleSource(args.Path); ok {
					res := api.OnResolveResult{Path: args.Path, Namespace: "vesper-runtime"}
					if sideEffectsFalse {
						res.SideEffects = api.SideEffectsFalse
					}
					return res, nil
				}
				return api.OnResolveResult{}, nil
			})
			build.OnLoad(api.OnLoadOptions{Filter: `.*`, Namespace: "vesper-runtime"}, func(args api.OnLoadArgs) (api.OnLoadResult, error) {
				var src string
				if args.Path == "@vesper/bridge" {
					src = bridgeRuntimeJS
				} else if modSrc, _, ok := appruntime.ModuleSource(args.Path); ok {
					src = modSrc
				} else {
					return api.OnLoadResult{}, fmt.Errorf("unknown runtime module %q", args.Path)
				}
				return api.OnLoadResult{Contents: &src, Loader: api.LoaderJS}, nil
			})

			registerAppFilesPlugin(build, files, "external import %q is not built-in; declare it in manifest.dependencies or use built-in packages (react, react-dom, recharts, @tanstack/react-table, lucide-react, clsx, @vesper/bridge)")
		},
	}

	res := api.Build(api.BuildOptions{
		EntryPoints:     []string{"__vesper_entry__"},
		Bundle:          true,
		Write:           false,
		Format:          api.FormatIIFE,
		Target:          api.ES2022,
		JSX:             api.JSXAutomatic,
		JSXImportSource: "react",
		TreeShaking:     api.TreeShakingTrue,
		Define: map[string]string{
			"process.env.NODE_ENV": `"production"`,
		},
		Plugins: []api.Plugin{plugin},
	})
	if len(res.Errors) > 0 {
		return "", "", formatBuildError("files", res.Errors)
	}
	if len(res.OutputFiles) == 0 {
		return "", "", apperr.Invalid("files", "bundler produced no output")
	}
	jsOut = string(res.OutputFiles[0].Contents)
	if len(jsOut)+len(cssOut) > MaxBundleBytes {
		return "", "", apperr.Invalid("files", "compiled bundle exceeds %d MB limit", MaxBundleBytes>>20)
	}
	return jsOut, cssOut, nil
}

// BundleMCPServer compiles a custom app's server-side MCP entrypoint (e.g. server.ts)
// into a self-contained CommonJS bundle for Node execution, permitting only relative
// imports from files and the virtual "@vesper/server" SDK.
func BundleMCPServer(entry string, files map[string]string) (string, error) {
	entry = path.Clean(strings.TrimPrefix(entry, "/"))
	if _, ok := files[entry]; !ok {
		return "", apperr.Invalid("manifest", "mcp_entry file %q not found", entry)
	}

	entryWrapper := fmt.Sprintf(`const { __hardenAndRun } = require("@vesper/server");
__hardenAndRun(() => require("./%s"));
`, entry)

	plugin := api.Plugin{
		Name: "vesper-custom-app-mcp",
		Setup: func(build api.PluginBuild) {
			build.OnResolve(api.OnResolveOptions{Filter: `^__vesper_mcp_entry__$`}, func(args api.OnResolveArgs) (api.OnResolveResult, error) {
				return api.OnResolveResult{Path: "__vesper_mcp_entry__.ts", Namespace: "vesper-mcp-entry"}, nil
			})
			build.OnLoad(api.OnLoadOptions{Filter: `.*`, Namespace: "vesper-mcp-entry"}, func(args api.OnLoadArgs) (api.OnLoadResult, error) {
				return api.OnLoadResult{Contents: &entryWrapper, Loader: api.LoaderJS}, nil
			})

			build.OnResolve(api.OnResolveOptions{Filter: `^@vesper/server$`}, func(args api.OnResolveArgs) (api.OnResolveResult, error) {
				return api.OnResolveResult{Path: args.Path, Namespace: "vesper-mcp-runtime"}, nil
			})
			build.OnLoad(api.OnLoadOptions{Filter: `.*`, Namespace: "vesper-mcp-runtime"}, func(args api.OnLoadArgs) (api.OnLoadResult, error) {
				src := serverRuntimeJS
				return api.OnLoadResult{Contents: &src, Loader: api.LoaderJS}, nil
			})

			registerAppFilesPlugin(build, files, "external import %q is not allowed in sandboxed MCP servers; use relative files or @vesper/server")
		},
	}

	res := api.Build(api.BuildOptions{
		EntryPoints: []string{"__vesper_mcp_entry__"},
		Bundle:      true,
		Write:       false,
		Platform:    api.PlatformNode,
		Format:      api.FormatCommonJS,
		Target:      api.ES2022,
		Plugins:     []api.Plugin{plugin},
	})
	if len(res.Errors) > 0 {
		return "", formatBuildError("files", res.Errors)
	}
	if len(res.OutputFiles) == 0 {
		return "", apperr.Invalid("files", "MCP server bundler produced no output")
	}
	return string(res.OutputFiles[0].Contents), nil
}

func registerAppFilesPlugin(build api.PluginBuild, files map[string]string, externalErrFmt string) {
	build.OnResolve(api.OnResolveOptions{Filter: `.*`}, func(args api.OnResolveArgs) (api.OnResolveResult, error) {
		if !strings.HasPrefix(args.Path, "./") && !strings.HasPrefix(args.Path, "../") && !strings.HasPrefix(args.Path, "/") {
			return api.OnResolveResult{
				Errors: []api.Message{{Text: fmt.Sprintf(externalErrFmt, args.Path)}},
			}, nil
		}
		baseDir := ""
		if args.Importer != "" && args.Namespace == "vesper-app" {
			baseDir = path.Dir(args.Importer)
		}
		joined := path.Clean(path.Join(baseDir, strings.TrimPrefix(args.Path, "/")))
		candidates := []string{
			joined,
			joined + ".tsx",
			joined + ".ts",
			joined + ".jsx",
			joined + ".js",
			joined + ".json",
			path.Join(joined, "index.tsx"),
			path.Join(joined, "index.ts"),
			path.Join(joined, "index.jsx"),
			path.Join(joined, "index.js"),
		}
		for _, cand := range candidates {
			if _, ok := files[cand]; ok {
				return api.OnResolveResult{Path: cand, Namespace: "vesper-app"}, nil
			}
		}
		return api.OnResolveResult{}, fmt.Errorf("file %q not found", args.Path)
	})

	build.OnLoad(api.OnLoadOptions{Filter: `.*`, Namespace: "vesper-app"}, func(args api.OnLoadArgs) (api.OnLoadResult, error) {
		src, ok := files[args.Path]
		if !ok {
			return api.OnLoadResult{}, fmt.Errorf("missing file %q", args.Path)
		}
		ext := strings.ToLower(path.Ext(args.Path))
		switch ext {
		case ".tsx":
			return api.OnLoadResult{Contents: &src, Loader: api.LoaderTSX}, nil
		case ".ts":
			return api.OnLoadResult{Contents: &src, Loader: api.LoaderTS}, nil
		case ".jsx":
			return api.OnLoadResult{Contents: &src, Loader: api.LoaderJSX}, nil
		case ".js":
			return api.OnLoadResult{Contents: &src, Loader: api.LoaderJS}, nil
		case ".json":
			return api.OnLoadResult{Contents: &src, Loader: api.LoaderJSON}, nil
		case ".css":
			empty := ""
			return api.OnLoadResult{Contents: &empty, Loader: api.LoaderJS}, nil
		case ".sql":
			quoted := fmt.Sprintf("export default %q;", src)
			return api.OnLoadResult{Contents: &quoted, Loader: api.LoaderJS}, nil
		default:
			return api.OnLoadResult{}, fmt.Errorf("cannot import %q", args.Path)
		}
	})
}

func formatBuildError(field string, errs []api.Message) error {
	var msgs []string
	for i, e := range errs {
		if i >= 5 {
			msgs = append(msgs, fmt.Sprintf("...and %d more error(s)", len(errs)-5))
			break
		}
		if e.Location != nil && e.Location.File != "" {
			msgs = append(msgs, fmt.Sprintf("%s:%d:%d: %s", e.Location.File, e.Location.Line, e.Location.Column+1, e.Text))
		} else {
			msgs = append(msgs, e.Text)
		}
	}
	return apperr.Invalid(field, "compile error: %s", strings.Join(msgs, "; "))
}

const bridgeRuntimeJS = `
import { useState, useEffect, useCallback } from "react";

let seq = 0;
let wsSeq = 0;
const pending = new Map();
const wsSockets = new Map();
const navListeners = new Set();
const eventListeners = new Set();
const playerListeners = new Set();

window.addEventListener("message", (event) => {
  const msg = event && event.data;
  if (!msg || typeof msg !== "object") return;
  if (msg.type === "vesper:response" && msg.id && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.ok) resolve(msg.data);
    else reject(new Error(msg.error || "Request failed"));
    return;
  }
  if (msg.type === "vesper:ws" && msg.connId && wsSockets.has(msg.connId)) {
    wsSockets.get(msg.connId)._handle(msg);
    return;
  }
  if (msg.type === "vesper:nav-select") {
    for (const fn of navListeners) {
      try { fn(msg.id); } catch {}
    }
    return;
  }
  if (msg.type === "vesper:player") {
    const state = { open: msg.open === true, theater: msg.theater === true, sidePanel: msg.sidePanel === true };
    for (const fn of playerListeners) {
      try { fn(state); } catch {}
    }
    return;
  }
  if (msg.type === "vesper:sse") {
    for (const fn of eventListeners) {
      try { fn(msg.event); } catch {}
    }
  }
});

function callHost(type, payload) {
  return new Promise((resolve, reject) => {
    const id = "req_" + (++seq);
    pending.set(id, { resolve, reject });
    window.parent.postMessage({ channel: "vesper:custom-app", id, type, payload }, "*");
  });
}

export function sql(query, params = []) {
  return callHost("sql", { query, params });
}

export function sqlBatch(statements) {
  return callHost("sql-batch", { statements: Array.isArray(statements) ? statements : [] });
}
sql.batch = sqlBatch;

export function api(method, path, body) {
  return callHost("api", { method, path, body });
}

export function mcp(connector, tool, args = {}) {
  return callHost("mcp", { connector, tool, arguments: args });
}

export function server(tool, args = {}) {
  return callHost("mcp", { connector: "self", tool, arguments: args });
}

export function setNav(items, activeId) {
  window.parent.postMessage({ channel: "vesper:custom-app", type: "set-nav", payload: { items, activeId } }, "*");
}

export function onNavSelect(handler) {
  navListeners.add(handler);
  return () => navListeners.delete(handler);
}

export function askDock(prompt) {
  window.parent.postMessage({ channel: "vesper:custom-app", type: "ask-dock", payload: { prompt } }, "*");
}

export function openUrl(url) {
  window.parent.postMessage({ channel: "vesper:custom-app", type: "open-url", payload: { url: String(url || "") } }, "*");
}

export function playVideo(url, opts) {
  const options = typeof opts === "string" ? { title: opts } : (opts && typeof opts === "object" ? opts : {});
  window.parent.postMessage({
    channel: "vesper:custom-app",
    type: "play-video",
    payload: {
      url: String(url || ""),
      ...(typeof options.title === "string" && options.title ? { title: options.title } : {}),
      ...(typeof options.theater === "boolean" ? { theater: options.theater } : {}),
      ...(typeof options.sidePanel === "boolean" ? { sidePanel: options.sidePanel } : {}),
      ...(typeof options.externalUrl === "string" && options.externalUrl ? { externalUrl: options.externalUrl } : {}),
    },
  }, "*");
}

// onPlayer hears the docked player open, close and enter or leave theater mode:
// handler({ open, theater }).
export function onPlayer(handler) {
  playerListeners.add(handler);
  return () => playerListeners.delete(handler);
}

export function onEvent(handler) {
  eventListeners.add(handler);
  return () => eventListeners.delete(handler);
}

// os exposes opt-in native macOS capabilities gated by explicit permissions
// (os.notifications, os.clipboard, os.file_picker).
export const os = {
  notify(opts) {
    const o = typeof opts === "string" ? { title: opts } : (opts && typeof opts === "object" ? opts : {});
    return callHost("os-notify", {
      title: typeof o.title === "string" ? o.title : "",
      ...(typeof o.subtitle === "string" && o.subtitle ? { subtitle: o.subtitle } : {}),
      ...(typeof o.body === "string" && o.body ? { body: o.body } : {}),
      ...(typeof o.silent === "boolean" ? { silent: o.silent } : {}),
    });
  },
  clipboard: {
    readText() {
      return callHost("os-clipboard-read", {});
    },
    writeText(text) {
      return callHost("os-clipboard-write", { text: String(text ?? "") });
    },
  },
  pickFiles(opts) {
    const o = opts && typeof opts === "object" ? opts : {};
    const extensions = Array.isArray(o.extensions)
      ? o.extensions.map((ext) => String(ext || "").trim()).filter(Boolean)
      : undefined;
    return callHost("os-file-pick", {
      ...(typeof o.multiple === "boolean" ? { multiple: o.multiple } : {}),
      ...(extensions && extensions.length ? { extensions } : {}),
      ...(typeof o.title === "string" && o.title ? { title: o.title } : {}),
    });
  },
};

const imageCache = new Map();
const resolvedImages = new Map();
const imageBlobUrls = new Set();

window.addEventListener("pagehide", () => {
  for (const sock of wsSockets.values()) {
    try { sock.close(1001, "pagehide"); } catch {}
  }
  wsSockets.clear();
  for (const blobUrl of imageBlobUrls) {
    try { URL.revokeObjectURL(blobUrl); } catch {}
  }
  imageBlobUrls.clear();
  resolvedImages.clear();
  imageCache.clear();
});

export function openWebSocket(url, opts) {
  const target = String(url || "").trim();
  const connId = "ws_" + (++wsSeq);
  const protocols = Array.isArray(opts && opts.protocols)
    ? opts.protocols.map((p) => String(p || "").trim()).filter(Boolean)
    : undefined;
  const listeners = { open: new Set(), message: new Set(), error: new Set(), close: new Set() };
  let state = 0; // 0 CONNECTING, 1 OPEN, 2 CLOSING, 3 CLOSED
  let protocol = "";

  const handle = {
    get readyState() { return state; },
    get protocol() { return protocol; },
    send(data) {
      if (state !== 1) return;
      window.parent.postMessage({
        channel: "vesper:custom-app",
        id: "",
        type: "ws-send",
        payload: { connId, data: String(data) },
      }, "*");
    },
    close(code, reason) {
      if (state === 2 || state === 3) return;
      state = 2;
      window.parent.postMessage({
        channel: "vesper:custom-app",
        id: "",
        type: "ws-close",
        payload: {
          connId,
          ...(typeof code === "number" ? { code } : {}),
          ...(typeof reason === "string" && reason ? { reason } : {}),
        },
      }, "*");
    },
    onOpen(fn) { listeners.open.add(fn); return () => listeners.open.delete(fn); },
    onMessage(fn) { listeners.message.add(fn); return () => listeners.message.delete(fn); },
    onError(fn) { listeners.error.add(fn); return () => listeners.error.delete(fn); },
    onClose(fn) { listeners.close.add(fn); return () => listeners.close.delete(fn); },
    _handle(msg) {
      if (msg.event === "open") {
        state = 1;
        protocol = typeof msg.protocol === "string" ? msg.protocol : "";
        for (const fn of listeners.open) { try { fn({ protocol }); } catch {} }
        return;
      }
      if (msg.event === "message") {
        for (const fn of listeners.message) { try { fn(msg.data); } catch {} }
        return;
      }
      if (msg.event === "error") {
        const err = new Error(msg.message || "WebSocket error");
        for (const fn of listeners.error) { try { fn(err); } catch {} }
        return;
      }
      if (msg.event === "close") {
        state = 3;
        wsSockets.delete(connId);
        const ev = { code: msg.code || 1000, reason: msg.reason || "", wasClean: msg.wasClean === true };
        for (const fn of listeners.close) { try { fn(ev); } catch {} }
      }
    },
  };

  wsSockets.set(connId, handle);
  window.parent.postMessage({
    channel: "vesper:custom-app",
    id: "",
    type: "ws-open",
    payload: { connId, url: target, ...(protocols && protocols.length ? { protocols } : {}) },
  }, "*");
  return handle;
}

export function loadImage(url) {
  const key = String(url || "").trim();
  if (!key) return Promise.reject(new Error("Image URL is required"));
  const existing = imageCache.get(key);
  if (existing) return existing;
  const promise = callHost("image", { url: key }).then(
    (res) => {
      const blobUrl = URL.createObjectURL(new Blob([res.bytes], { type: res.mime || "image/png" }));
      imageBlobUrls.add(blobUrl);
      resolvedImages.set(key, blobUrl);
      return blobUrl;
    },
    (err) => {
      imageCache.delete(key);
      throw err;
    },
  );
  imageCache.set(key, promise);
  return promise;
}

export function useImageUrl(url) {
  const key = typeof url === "string" ? url.trim() : "";
  const [src, setSrc] = useState(() => (key ? resolvedImages.get(key) ?? null : null));
  const [loading, setLoading] = useState(() => Boolean(key && !resolvedImages.has(key)));
  const [error, setError] = useState(null);
  useEffect(() => {
    if (!key) {
      setSrc(null);
      setLoading(false);
      setError(null);
      return;
    }
    const cached = resolvedImages.get(key);
    if (cached) {
      setSrc(cached);
      setLoading(false);
      setError(null);
      return;
    }
    let cancelled = false;
    setSrc(null);
    setLoading(true);
    setError(null);
    loadImage(key).then(
      (blobUrl) => {
        if (!cancelled) {
          setSrc(blobUrl);
          setLoading(false);
        }
      },
      (err) => {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : String(err));
          setLoading(false);
        }
      },
    );
    return () => { cancelled = true; };
  }, [key]);
  return { src, loading, error };
}

export function useBridgeQuery(fn, deps = []) {
  const [data, setData] = useState(undefined);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const [tick, setTick] = useState(0);
  const refetch = useCallback(() => setTick((t) => t + 1), []);
  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    Promise.resolve().then(() => fn()).then(
      (res) => { if (!cancelled) { setData(res); setLoading(false); } },
      (err) => { if (!cancelled) { setError(err instanceof Error ? err.message : String(err)); setLoading(false); } },
    );
    return () => { cancelled = true; };
  }, [...deps, tick]);
  return { data, loading, error, refetch };
}
`

const serverRuntimeJS = `
const realStdoutWrite = process.stdout.write.bind(process.stdout);
const realExit = process.exit.bind(process);
process.stdout.write = process.stderr.write.bind(process.stderr);
console.log = console.error.bind(console);
console.info = console.error.bind(console);
console.warn = console.error.bind(console);
console.debug = console.error.bind(console);

let nextRpcId = 1;
const pendingRpcs = new Map();

function emit(msg) {
  realStdoutWrite(JSON.stringify(msg) + "\n");
}

// finish sends the last message and exits once it has been written: exiting straight after a
// write larger than the pipe buffer (a ~1 MB tool result) cut the line short, and the host saw
// truncated JSON.
function finish(msg) {
  realStdoutWrite(JSON.stringify(msg) + "\n", () => realExit(0));
}

function callHost(method, params) {
  return new Promise((resolve, reject) => {
    const id = nextRpcId++;
    pendingRpcs.set(id, { resolve, reject });
    emit({ type: "rpc", id, method, params });
  });
}

function normalizeHeaders(headers) {
  if (!headers) return {};
  if (typeof Headers !== "undefined" && headers instanceof Headers) {
    const out = {};
    headers.forEach((v, k) => { out[k] = v; });
    return out;
  }
  if (Array.isArray(headers)) {
    const out = {};
    for (const pair of headers) {
      if (Array.isArray(pair) && pair.length >= 2) out[String(pair[0])] = String(pair[1]);
    }
    return out;
  }
  const out = {};
  for (const [k, v] of Object.entries(headers)) {
    if (v !== undefined && v !== null) out[String(k)] = String(v);
  }
  return out;
}

function toResponse(raw) {
  const status = Number(raw?.status ?? 0);
  const body = typeof raw?.body === "string" ? raw.body : "";
  const bodyBase64 = typeof raw?.body_base64 === "string" ? raw.body_base64 : "";
  const isBinary = Boolean(raw?.binary) || typeof raw?.body_base64 === "string";
  const headers = raw?.headers && typeof raw.headers === "object" ? raw.headers : {};
  const contentType = raw?.content_type ?? "";
  const toBuffer = () => (isBinary ? Buffer.from(bodyBase64, "base64") : Buffer.from(body, "utf8"));
  return {
    status,
    ok: status >= 200 && status < 300,
    headers,
    body,
    bodyBase64,
    truncated: Boolean(raw?.truncated),
    redactions: Number(raw?.redactions ?? 0),
    contentType,
    async text() { return body; },
    async json() { return JSON.parse(body); },
    async arrayBuffer() {
      const buf = toBuffer();
      return buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength);
    },
    async bytes() {
      return new Uint8Array(toBuffer());
    },
    async base64() {
      return isBinary ? bodyBase64 : Buffer.from(body, "utf8").toString("base64");
    },
    async dataUrl(mimeType) {
      const fallback = String(contentType).split(";")[0].trim() || "application/octet-stream";
      const mime = typeof mimeType === "string" && mimeType.trim() ? mimeType.trim() : fallback;
      const b64 = isBinary ? bodyBase64 : Buffer.from(body, "utf8").toString("base64");
      return "data:" + mime + ";base64," + b64;
    },
  };
}

function buildRequestParams(url, init = {}) {
  const method = String(init.method || "GET").toUpperCase();
  const headers = normalizeHeaders(init.headers);
  const out = { url: String(url), method, headers };
  if (init.json !== undefined) {
    out.json = init.json;
  } else if (init.body !== undefined && init.body !== null) {
    out.body = typeof init.body === "string" ? init.body : JSON.stringify(init.body);
  }
  return out;
}

export function defineServer(def) {
  return { __vesperServer: true, ...(def || {}) };
}

export function sql(query, params = []) {
  return callHost("sql", { query, params });
}

export function sqlBatch(statements) {
  return callHost("sql_batch", { statements: Array.isArray(statements) ? statements : [] });
}
sql.batch = sqlBatch;

export function api(method, path, body) {
  return callHost("api", { method, path, body });
}

export async function secretFetch(secret, url, init = {}) {
  const params = buildRequestParams(url, init);
  params.secret = String(secret || "");
  const res = await callHost("secret_fetch", params);
  return toResponse(res);
}

// media downloads direct video files (or imports videos produced by a Nix job)
// into Vesper (app.media:download) so they play locally, and relays live HLS
// playlists on the local network (app.media:relay) for native playback and AirPlay:
// pass the returned play_url to playVideo.
export const media = {
  download(url) {
    return callHost("media_download", { url: String(url) });
  },
  import(jobId, path) {
    return callHost("media_import", { job_id: String(jobId), path: String(path) });
  },
  status(id) {
    return callHost("media_status", { id: String(id) });
  },
  delete(id) {
    return callHost("media_delete", { id: String(id) });
  },
  relayHLS(spec) {
    return callHost("media_relay_hls", spec || {});
  },
  stopRelay(id) {
    return callHost("media_stop_relay", { id: String(id) });
  },
};

// nix runs user-approved Nix packages (nix:<pkg>) in a per-job scratch directory.
export const nix = {
  start(spec) {
    return callHost("nix_start", spec || {});
  },
  run(spec) {
    return callHost("nix_run", spec || {});
  },
  status(id) {
    return callHost("nix_status", { id: String(id) });
  },
  cancel(id) {
    return callHost("nix_cancel", { id: String(id) });
  },
  delete(id) {
    return callHost("nix_delete", { id: String(id) });
  },
  readFile(id, path, opts) {
    const enc = typeof opts === "string" ? opts : (opts && typeof opts === "object" ? opts.encoding : "");
    return callHost("nix_read_file", { id: String(id), path: String(path), encoding: String(enc || "utf8") });
  },
  profileStatus() {
    return callHost("nix_profile_status", {});
  },
  syncProfile() {
    return callHost("nix_sync_profile", {});
  },
};

export async function fetch(url, init = {}) {
  const params = buildRequestParams(url, init);
  const res = await callHost("http_fetch", params);
  return toResponse(res);
}

const TOOL_NAME_RE = /^[A-Za-z0-9_.:-]{1,128}$/;

function normalizeTools(mod) {
  const target = mod && (mod.default || mod.server || mod);
  const rawTools = target && (target.tools !== undefined ? target.tools : target);
  const out = [];
  const seen = new Set();

  const addTool = (name, entry) => {
    if (!entry || typeof entry !== "object") {
      throw new Error("tool " + JSON.stringify(name) + " must be an object");
    }
    const n = String(name || "").trim();
    if (!TOOL_NAME_RE.test(n)) {
      throw new Error("invalid tool name " + JSON.stringify(n));
    }
    if (seen.has(n)) {
      throw new Error("duplicate tool name " + JSON.stringify(n));
    }
    const desc = typeof entry.description === "string" ? entry.description.trim() : "";
    if (!desc) {
      throw new Error("tool " + JSON.stringify(n) + " must have a non-empty description");
    }
    const handler = typeof entry.handler === "function" ? entry.handler : typeof entry.execute === "function" ? entry.execute : null;
    if (!handler) {
      throw new Error("tool " + JSON.stringify(n) + " must define a handler function");
    }
    let schema = entry.inputSchema ?? entry.input_schema;
    if (!schema || typeof schema !== "object" || Array.isArray(schema)) {
      schema = { type: "object", properties: {} };
    }
    if (schema.type !== "object") {
      schema = { ...schema, type: "object" };
    }
    seen.add(n);
    out.push({ name: n, description: desc, input_schema: schema, handler });
  };

  if (Array.isArray(rawTools)) {
    for (const item of rawTools) addTool(item?.name, item);
  } else if (rawTools && typeof rawTools === "object") {
    for (const [k, v] of Object.entries(rawTools)) addTool(v?.name || k, v);
  } else {
    throw new Error("MCP server entry must export defineServer({ tools: ... })");
  }
  return out;
}

function disableProp(obj, prop) {
  if (!obj) return;
  try {
    Object.defineProperty(obj, prop, {
      value: undefined,
      writable: false,
      enumerable: false,
      configurable: false,
    });
  } catch {
    try { delete obj[prop]; } catch {}
  }
}

function hardenRuntime() {
  globalThis.fetch = fetch;
  try { delete globalThis.WebSocket; } catch {}
  try { delete globalThis.require; } catch {}

  const denyModuleLoad = (id) => {
    throw new Error("Node module loading is disabled in custom app MCP sandbox: " + String(id));
  };
  let ModuleCtor = null;
  try {
    if (typeof process.getBuiltinModule === "function") {
      const mod = process.getBuiltinModule("node:module");
      ModuleCtor = mod && (mod.Module || mod);
    }
  } catch {}
  if (!ModuleCtor && typeof module !== "undefined" && module && module.constructor) {
    ModuleCtor = module.constructor;
  }
  if (ModuleCtor) {
    for (const fnName of ["_load", "createRequire", "createRequireFromPath", "_resolveFilename", "register"]) {
      try {
        Object.defineProperty(ModuleCtor, fnName, {
          value: denyModuleLoad,
          writable: false,
          configurable: false,
        });
      } catch {}
    }
    if (ModuleCtor.prototype) {
      try {
        Object.defineProperty(ModuleCtor.prototype, "require", {
          value: denyModuleLoad,
          writable: false,
          configurable: false,
        });
      } catch {}
    }
  }
  if (typeof module !== "undefined" && module) {
    try {
      Object.defineProperty(module, "require", {
        value: denyModuleLoad,
        writable: false,
        configurable: false,
      });
    } catch {}
  }

  for (const prop of ["getBuiltinModule", "binding", "_linkedBinding", "dlopen", "mainModule"]) {
    disableProp(process, prop);
  }
}

export function __hardenAndRun(loadEntry) {
  const stdin = process.stdin;
  stdin.setEncoding("utf8");
  hardenRuntime();

  let tools = [];
  let loadError = null;
  try {
    const mod = loadEntry();
    tools = normalizeTools(mod);
  } catch (err) {
    loadError = err;
  }

  let buf = "";
  stdin.on("data", (chunk) => {
    buf += chunk;
    let idx;
    while ((idx = buf.indexOf("\n")) !== -1) {
      const line = buf.slice(0, idx).trim();
      buf = buf.slice(idx + 1);
      if (!line) continue;
      let msg;
      try {
        msg = JSON.parse(line);
      } catch (err) {
        finish({ type: "done", ok: false, error: "invalid worker protocol JSON: " + err.message });
        return;
      }
      if (msg.type === "rpc_result") {
        const waiter = pendingRpcs.get(msg.id);
        if (waiter) {
          pendingRpcs.delete(msg.id);
          if (msg.ok) {
            waiter.resolve(msg.result);
          } else {
            const err = new Error(msg.error || "Host RPC failed");
            if (msg.approval_required) err.approvalRequired = msg.approval_required;
            waiter.reject(err);
          }
        }
        continue;
      }
      if (msg.type === "init") {
        void handleInit(msg, tools, loadError);
      }
    }
  });
  stdin.resume();
}

async function handleInit(msg, tools, loadError) {
  if (loadError) {
    finish({ type: "done", ok: false, error: loadError?.message || String(loadError) });
    return;
  }
  try {
    if (msg.op === "list_tools") {
      finish({
        type: "done",
        ok: true,
        result: {
          tools: tools.map(({ name, description, input_schema }) => ({ name, description, input_schema })),
        },
      });
      return;
    }
    if (msg.op === "call_tool") {
      const t = tools.find((x) => x.name === msg.tool);
      if (!t) {
        finish({ type: "done", ok: false, error: "unknown tool " + JSON.stringify(msg.tool) });
        return;
      }
      const args = msg.arguments && typeof msg.arguments === "object" && !Array.isArray(msg.arguments) ? msg.arguments : {};
      const res = await t.handler(args);
      finish({ type: "done", ok: true, result: res === undefined ? null : res });
      return;
    }
    finish({ type: "done", ok: false, error: "unknown worker op " + JSON.stringify(msg.op) });
  } catch (err) {
    finish({
      type: "done",
      ok: false,
      error: err?.message || String(err),
      ...(err?.approvalRequired ? { approval_required: err.approvalRequired } : {}),
    });
  }
}
`
