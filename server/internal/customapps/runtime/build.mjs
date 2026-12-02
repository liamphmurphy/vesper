#!/usr/bin/env node
// Reproducible builder for Vesper Custom Apps' embedded fast-tier UI runtime.
// Produces compact gzipped ESM modules in dist/*.js.gz embedded into the Go
// binary so React 19, Recharts, TanStack Table, Lucide, and clsx compile in
// milliseconds with zero microVM boot, zero network access, and zero dynamic
// require() calls in browser IIFE bundles.
import * as esbuild from "esbuild";
import { gzipSync } from "node:zlib";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const distDir = join(here, "dist");
const req = createRequire(import.meta.url);

rmSync(distDir, { recursive: true, force: true });
mkdirSync(distDir, { recursive: true });

const common = {
  bundle: true,
  format: "esm",
  target: "es2022",
  minify: true,
  treeShaking: true,
  write: false,
  define: {
    "process.env.NODE_ENV": '"production"',
  },
};

function emitGzip(filename, code) {
  if (code.includes("Dynamic require of")) {
    throw new Error(`${filename} contains a dynamic require() fallback shim`);
  }
  const gz = gzipSync(Buffer.from(code, "utf8"), { level: 9 });
  writeFileSync(join(distDir, filename + ".gz"), gz);
  console.log(
    `built ${filename.padEnd(28)} raw=${String(code.length).padStart(7)} B  gz=${String(gz.length).padStart(6)} B`
  );
}

// Convert both ESM imports and CJS require("react" | "react-dom" | ...) into
// static ESM imports of those virtual runtime specifiers so no dynamic
// require() shim is ever emitted for browser IIFE bundles.
function staticReactExternalsPlugin(pkgs) {
  const pkgSet = new Set(pkgs);
  return {
    name: "static-react-externals",
    setup(build) {
      build.onResolve({ filter: /^[^./]/ }, (args) => {
        if (!pkgSet.has(args.path)) return null;
        if (args.namespace === "vesper-static-ext") {
          return { path: args.path, external: true };
        }
        return { path: args.path, namespace: "vesper-static-ext" };
      });
      build.onLoad({ filter: /.*/, namespace: "vesper-static-ext" }, (args) => {
        return {
          contents: `import * as __m from ${JSON.stringify(args.path)}; export default __m.default ?? __m; export * from ${JSON.stringify(args.path)};`,
          loader: "js",
        };
      });
    },
  };
}

async function bundleVirtual(stdinContents, opts = {}) {
  const res = await esbuild.build({
    ...common,
    stdin: {
      contents: stdinContents,
      resolveDir: here,
      loader: "js",
    },
    ...opts,
  });
  return res.outputFiles[0].text;
}

function validIdent(k) {
  return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(k) && k !== "default" && k !== "__esModule";
}

function makeReexportWrapper(coreExportName, modObj, extraAliases = []) {
  const keys = Object.keys(modObj).filter(validIdent).sort();
  const lines = [
    `import { ${coreExportName} as __m } from "__vesper_react_core__";`,
    `export default __m;`,
    ...keys.map((k) => `export const ${k} = __m.${k};`),
    ...extraAliases,
  ];
  return lines.join("\n") + "\n";
}

// 1. Combined React 19 core (react + react/jsx-runtime + react-dom + react-dom/client + react-is)
// Bundled into one module graph so all internals share a single React instance
// with zero dynamic require() calls.
const reactCoreJS = await bundleVirtual(`
  import React from "react";
  import * as JSXRuntime from "react/jsx-runtime";
  import * as ReactDOM from "react-dom";
  import * as ReactDOMClient from "react-dom/client";
  import * as ReactIs from "react-is";
  export { React, JSXRuntime, ReactDOM, ReactDOMClient, ReactIs };
`);
emitGzip("react-core.js", reactCoreJS);

// 2. Named ESM wrappers for each React specifier.
const reactMod = req("react");
const jsxMod = req("react/jsx-runtime");
const reactDOMMod = req("react-dom");
const reactDOMClientMod = req("react-dom/client");
const reactIsMod = req("react-is");

emitGzip("react.js", makeReexportWrapper("React", reactMod));
emitGzip(
  "react-jsx-runtime.js",
  makeReexportWrapper("JSXRuntime", jsxMod, [
    `export const jsxDEV = __m.jsx;`,
  ])
);
emitGzip("react-dom.js", makeReexportWrapper("ReactDOM", reactDOMMod));
emitGzip("react-dom-client.js", makeReexportWrapper("ReactDOMClient", reactDOMClientMod));
emitGzip("react-is.js", makeReexportWrapper("ReactIs", reactIsMod));

// 3. Recharts v3 (LineChart, AreaChart, BarChart, PieChart, ComposedChart, Sankey, etc.)
const rechartsJS = await bundleVirtual(
  `export * from "recharts";`,
  {
    plugins: [
      staticReactExternalsPlugin([
        "react",
        "react/jsx-runtime",
        "react/jsx-dev-runtime",
        "react-dom",
        "react-dom/client",
        "react-is",
      ]),
    ],
  }
);
emitGzip("recharts.js", rechartsJS);

// 4. TanStack Table v8
const tanstackTableJS = await bundleVirtual(
  `export * from "@tanstack/react-table";`,
  {
    plugins: [
      staticReactExternalsPlugin(["react", "react/jsx-runtime", "react-dom"]),
    ],
  }
);
emitGzip("tanstack-react-table.js", tanstackTableJS);

// 5. Lucide React icons — emit unminified intermediate to annotate
// createLucideIcon calls as /* @__PURE__ */ and strip bare __iconData*.node;
// expressions so esbuild tree-shakes unused icons down to ~4 KB per app.
const lucideRaw = await bundleVirtual(
  `
  export { default as createLucideIcon } from "lucide-react/dist/esm/createLucideIcon.mjs";
  export * from "lucide-react/dist/esm/icons/index.mjs";
`,
  {
    minify: false,
    plugins: [staticReactExternalsPlugin(["react", "react/jsx-runtime"])],
  }
);
const lucideTreeShakeable = lucideRaw
  .replace(/^__iconData\d*\.node;\n/gm, "")
  .replace(/= createLucideIcon\(/g, "= /* @__PURE__ */ createLucideIcon(");
emitGzip("lucide-react.js", lucideTreeShakeable);

// 6. clsx
const clsxJS = await bundleVirtual(`
  export * from "clsx";
  export { default } from "clsx";
`);
emitGzip("clsx.js", clsxJS);
