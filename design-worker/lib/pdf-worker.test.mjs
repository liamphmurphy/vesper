import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { BrowserUnavailableError, buildBrowserArgs, countPdfPagesFallback, findBrowser, FONT_ORIGIN } from "./pdf/cdp.ts";
import { buildDocumentHtml, handlePdf, parseDimensionInches, PDF_MAX_CONCURRENT, pdfDeps, resolvePageSize } from "./pdf/render.ts";
import { sanitizeInlineStyle, sanitizePrintTemplateHtml } from "./pdf/sanitize.ts";

const TOKEN = "pdf-test-token";
process.env.DESIGN_WORKER_TOKEN = TOKEN;

const FAKE_PDF = Buffer.from("%PDF-1.4\n1 0 obj\n<< /Type /Page >>\nendobj\n2 0 obj\n<< /Type /Page >>\nendobj\n%%EOF\n");
const FAKE_PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

const call = (payload, token = TOKEN) =>
  handlePdf(
    new Request("http://x/internal/designs/pdf", {
      method: "POST",
      headers: token === null ? {} : { authorization: `Bearer ${token}` },
      body: typeof payload === "string" ? payload : JSON.stringify(payload),
    }),
  );

test("refuses missing or wrong bearer token", async () => {
  assert.equal((await call({ html: "<h1>Hi</h1>" }, null)).status, 401);
  assert.equal((await call({ html: "<h1>Hi</h1>" }, "wrong")).status, 401);
  delete process.env.DESIGN_WORKER_TOKEN;
  try {
    assert.equal((await call({ html: "<h1>Hi</h1>" }, "")).status, 401);
  } finally {
    process.env.DESIGN_WORKER_TOKEN = TOKEN;
  }
});

test("parseDimensionInches converts units and rejects out-of-range values", () => {
  assert.equal(parseDimensionInches("0.5in", "m", 0, 4), 0.5);
  assert.ok(Math.abs(parseDimensionInches("25.4mm", "m", 0, 4) - 1) < 1e-6);
  assert.ok(Math.abs(parseDimensionInches("2.54cm", "m", 0, 4) - 1) < 1e-6);
  assert.equal(parseDimensionInches("72pt", "m", 0, 4), 1);
  assert.equal(parseDimensionInches("96px", "m", 0, 4), 1);
  assert.equal(parseDimensionInches(0.75, "m", 0, 4), 0.75);
  assert.throws(() => parseDimensionInches("-1in", "m", 0, 4));
  assert.throws(() => parseDimensionInches("5in", "m", 0, 4));
  assert.throws(() => parseDimensionInches("10rem", "m", 0, 4));
});

test("resolvePageSize handles presets and custom sizes", () => {
  assert.deepEqual(resolvePageSize(undefined), { widthIn: 8.5, heightIn: 11, label: "Letter" });
  assert.deepEqual(resolvePageSize("A4"), { widthIn: 8.27, heightIn: 11.69, label: "A4" });
  assert.deepEqual(resolvePageSize({ width_in: 6, height_in: 9 }), { widthIn: 6, heightIn: 9, label: "6×9in" });
  assert.throws(() => resolvePageSize("folio"));
  assert.throws(() => resolvePageSize({ width_in: 1, height_in: 9 }));
});

test("buildDocumentHtml wraps fragments and injects bundled fonts without clobbering full docs", () => {
  const frag = buildDocumentHtml("<h1>Hello</h1>", "h1 { color: navy; }");
  assert.match(frag, /^<!doctype html>/i);
  assert.ok(frag.includes(`${FONT_ORIGIN}/designs/Inter-Regular.ttf`));
  assert.ok(frag.includes(`${FONT_ORIGIN}/slides/LiberationSerif-Regular.ttf`));
  assert.ok(frag.includes("h1 { color: navy; }"));
  assert.ok(frag.includes("<h1>Hello</h1>"));

  const full = buildDocumentHtml("<!doctype html><html><head><title>Doc</title><style>body{color:#111}</style></head><body><p>Body</p></body></html>", "p{margin:0}");
  const baseIdx = full.indexOf("data-vesper-pdf-base");
  const docStyleIdx = full.indexOf("body{color:#111}");
  const userIdx = full.indexOf("data-vesper-pdf-user");
  assert.ok(baseIdx > 0 && docStyleIdx > baseIdx && userIdx > docStyleIdx);
});

test("countPdfPagesFallback counts page objects without matching /Pages", () => {
  assert.equal(countPdfPagesFallback(FAKE_PDF), 2);
  assert.equal(countPdfPagesFallback(Buffer.from("%PDF-1.4\n<< /Type /Pages /Count 3 >>\n<< /Type /Page >>\n")), 1);
});

test("findBrowser prefers explicit env override and scans Playwright cache", () => {
  const dir = mkdtempSync(join(tmpdir(), "vesper-browser-test-"));
  try {
    const fakeBin = join(dir, "fake-chrome");
    writeFileSync(fakeBin, "");
    assert.equal(findBrowser({ VESPER_PDF_BROWSER: fakeBin, HOME: dir, PATH: "" }, "linux"), fakeBin);

    const pwDir = join(dir, "pw");
    const pwBin = join(pwDir, "chromium-1200", "chrome-linux", "chrome");
    mkdirSync(join(pwDir, "chromium-1200", "chrome-linux"), { recursive: true });
    writeFileSync(pwBin, "");
    assert.equal(findBrowser({ PLAYWRIGHT_BROWSERS_PATH: pwDir, HOME: dir, PATH: "" }, "linux"), pwBin);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("handlePdf validates inputs and returns pdf_base64, page count and previews", async () => {
  const real = pdfDeps.render;
  let captured = null;
  pdfDeps.render = async (opts) => {
    captured = opts;
    return { pdf: FAKE_PDF, pages: 2, previews: [{ page: 1, png: FAKE_PNG, width: 850, height: 1100 }] };
  };
  try {
    for (const bad of [
      "not json",
      {},
      { html: "   " },
      { html: "<p>a</p>", orientation: "diagonal" },
      { html: "<p>a</p>", page_size: "unknown" },
      { html: "<p>a</p>", margins: "9in" },
      { html: "<p>a</p>", preview_pages: [1, 2, 3, 4, 5] },
      { html: "<p>a</p>", preview_pages: [0] },
      { html: "<p>a</p>", print_background: "yes" },
    ]) {
      const r = await call(bad);
      assert.equal(r.status, 400, JSON.stringify(bad));
      assert.equal(typeof (await r.json()).message, "string");
    }

    const ok = await call({
      html: "<h1>Quarterly Review</h1>",
      css: "h1 { font-size: 24pt; }",
      page_size: "a4",
      orientation: "landscape",
      margins: { top: "20mm", left: "15mm" },
      footer_html: "<div style='font-size:9px'><span class='pageNumber'></span></div>",
      preview_pages: [1],
    });
    assert.equal(ok.status, 200);
    const out = await ok.json();
    assert.equal(out.pages, 2);
    assert.equal(out.page_size, "A4 landscape");
    assert.equal(Buffer.from(out.pdf_base64, "base64").toString("latin1"), FAKE_PDF.toString("latin1"));
    assert.equal(out.previews.length, 1);
    assert.equal(out.previews[0].page, 1);
    assert.equal(out.previews[0].width, 850);
    assert.ok(captured);
    assert.equal(captured.landscape, true);
    assert.equal(captured.paperWidthIn, 8.27);
    assert.ok(Math.abs(captured.marginTopIn - 20 / 25.4) < 1e-6);
    assert.equal(captured.marginBottomIn, 0.8);
    assert.deepEqual(captured.previewPages, [1]);
  } finally {
    pdfDeps.render = real;
  }
});

test("handlePdf enforces concurrency (503), timeout (504) and missing browser (503)", async () => {
  const real = pdfDeps.render;
  let release;
  const gate = new Promise((r) => (release = r));
  pdfDeps.render = async () => {
    await gate;
    return { pdf: FAKE_PDF, pages: 1, previews: [] };
  };
  try {
    const held = Array.from({ length: PDF_MAX_CONCURRENT }, () => call({ html: "<p>a</p>" }));
    await new Promise((r) => setTimeout(r, 20));
    const busy = await call({ html: "<p>a</p>" });
    assert.equal(busy.status, 503);
    release();
    for (const r of await Promise.all(held)) assert.equal(r.status, 200);

    pdfDeps.render = async () => {
      throw new BrowserUnavailableError("no Chrome found");
    };
    const missing = await call({ html: "<p>a</p>" });
    assert.equal(missing.status, 503);
    assert.match((await missing.json()).message, /no Chrome found/);

    const realTimeout = AbortSignal.timeout;
    AbortSignal.timeout = () => AbortSignal.abort();
    pdfDeps.render = () => new Promise(() => {});
    try {
      const slow = await call({ html: "<p>a</p>" });
      assert.equal(slow.status, 504);
    } finally {
      AbortSignal.timeout = realTimeout;
    }
  } finally {
    pdfDeps.render = real;
  }
});

test("handlePdf accepts large inlined data: URI images (JPEG, PNG, WebP) above legacy 8 MB limit", async () => {
  const real = pdfDeps.render;
  let captured = null;
  pdfDeps.render = async (opts) => {
    captured = opts;
    return { pdf: FAKE_PDF, pages: 1, previews: [{ page: 1, png: FAKE_PNG, width: 850, height: 1100 }] };
  };
  try {
    const bigWebp = "data:image/webp;base64," + "A".repeat(9 * 1024 * 1024);
    const html = `<img src="${bigWebp}"><img src="data:image/jpeg;base64,/9j/4AAQ"><img src="data:image/png;base64,iVBORw0KGgo=">`;
    const ok = await call({ html, preview_pages: [1] });
    assert.equal(ok.status, 200);
    assert.ok(captured);
    assert.ok(captured.html.includes("data:image/webp;base64,"));
    assert.ok(captured.html.includes("data:image/jpeg;base64,"));
    assert.ok(captured.html.includes("data:image/png;base64,"));
  } finally {
    pdfDeps.render = real;
  }
});

test("sanitizePrintTemplateHtml preserves valid Chromium print headers/footers and safe raster data: images", () => {
  const valid =
    `<div style="font-size:9px;width:100%;text-align:center;color:#333" dir="ltr" lang="en-US">` +
    `Page <span class="pageNumber"></span> of <span class="totalPages"></span> · ` +
    `<span class="date"></span> · <span class="title"></span> · <span class="url"></span>` +
    `<img src="data:image/png;base64,iVBORw0KGgo=" alt="Logo" width="24" height="24">` +
    `<table><thead><tr><th colspan="2"><strong>Summary</strong></th></tr></thead>` +
    `<tbody><tr><td><em>Left</em></td><td><small>Right</small><br><hr></td></tr></tbody></table>` +
    `</div>`;
  const out = sanitizePrintTemplateHtml(valid);
  assert.ok(out.includes('class="pageNumber"'));
  assert.ok(out.includes('class="totalPages"'));
  assert.ok(out.includes('class="date"'));
  assert.ok(out.includes('class="title"'));
  assert.ok(out.includes('class="url"'));
  assert.ok(out.includes('dir="ltr"'));
  assert.ok(out.includes('lang="en-US"'));
  assert.ok(out.includes("font-size: 9px"));
  assert.ok(out.includes("width: 100%"));
  assert.ok(out.includes("text-align: center"));
  assert.ok(out.includes('src="data:image/png;base64,iVBORw0KGgo="'));
  assert.ok(out.includes('alt="Logo"'));
  assert.ok(out.includes('colspan="2"'));
  // Idempotent on already-sanitized output.
  assert.equal(sanitizePrintTemplateHtml(out), out);

  // Also allows jpeg, gif, webp base64 data URIs.
  for (const mime of ["image/jpeg", "image/gif", "image/webp"]) {
    const imgOut = sanitizePrintTemplateHtml(`<img src="data:${mime};base64,AAAA">`);
    assert.equal(imgOut, `<img src="data:${mime};base64,AAAA">`);
  }
});

test("sanitizePrintTemplateHtml strips scripts, dangerous tags, event handlers, and external/SVG URLs", () => {
  const attacks = [
    `<script>fetch("http://127.0.0.1:8080/secret")</script><span class="pageNumber"></span>`,
    `<iframe src="http://127.0.0.1:8080/"></iframe>`,
    `<img src="http://127.0.0.1:11439/ping" onerror="alert(1)">`,
    `<img src="https://evil.example/leak.png">`,
    `<img src="file:///etc/passwd">`,
    `<img src="//127.0.0.1:8080/leak">`,
    `<img src="&#104;ttp://127.0.0.1:8080/entity">`,
    `<img src="data:image/svg+xml;base64,PHN2ZyBvbmxvYWQ9YWxlcnQoMSk+PC9zdmc+">`,
    `<link rel="stylesheet" href="http://127.0.0.1:8080/x.css">`,
    `<meta http-equiv="refresh" content="0;url=http://127.0.0.1:8080">`,
    `<base href="http://127.0.0.1:8080/">`,
    `<object data="http://127.0.0.1:8080/x"></object>`,
    `<embed src="http://127.0.0.1:8080/x">`,
    `<form action="http://127.0.0.1:8080/x"><input type="submit"></form>`,
    `<svg><svg></svg><script>alert(1)</script><image href="http://127.0.0.1:8080/x"/></svg>`,
    `<math><mtext><script>alert(1)</script></mtext></math>`,
    `<style>@import url("http://127.0.0.1:8080/s.css"); body { background: url(http://127.0.0.1:8080/b); }</style>`,
    `<div onload="fetch('http://127.0.0.1:8080')" onclick=alert(1) style="font-size:9px;background:url(http://127.0.0.1:8080/bg);color:#111">Safe</div>`,
    `<div style="background:u/**/rl(http://127.0.0.1:8080/c)">X</div>`,
    `<div style="background:\\75\\72\\6c(http://127.0.0.1:8080/e)">X</div>`,
    `<div style="background:&#117;rl(http://127.0.0.1:8080/h)">X</div>`,
    `<div style="behavior:url(x.htc);-moz-binding:url(x.xml);width:expression(alert(1))">X</div>`,
    `<div style="background-image:image-set('http://127.0.0.1:8080/a.png' 1x)">X</div>`,
  ];

  for (const payload of attacks) {
    const out = sanitizePrintTemplateHtml(payload);
    assert.doesNotMatch(out, /<script|<iframe|<link|<meta|<base|<object|<embed|<form|<svg|<math|<style/i, payload);
    assert.doesNotMatch(out, /\bon[a-z]+\s*=/i, payload);
    assert.doesNotMatch(out, /127\.0\.0\.1|evil\.example|file:\/\/|javascript:|vbscript:|image\/svg\+xml/i, payload);
    assert.doesNotMatch(out, /url\s*\(|@import|expression\s*\(|-moz-binding|behavior|image-set\s*\(/i, payload);
    assert.doesNotMatch(out, /alert\(/i, payload);
  }

  // Safe declarations on the same element survive while dangerous ones are dropped.
  const mixed = sanitizePrintTemplateHtml(
    `<div onload="alert(1)" style="font-size:9px;background:url(http://127.0.0.1:8080/bg);color:#111">Safe</div>`,
  );
  assert.equal(mixed, `<div style="font-size: 9px; color: #111">Safe</div>`);
  assert.equal(sanitizeInlineStyle("font-size: 10px; background: url(http://127.0.0.1)"), "font-size: 10px");
});

test("handlePdf sanitizes header_html and footer_html before calling the PDF renderer", async () => {
  const real = pdfDeps.render;
  let captured = null;
  pdfDeps.render = async (opts) => {
    captured = opts;
    return { pdf: FAKE_PDF, pages: 1, previews: [] };
  };
  try {
    const res = await call({
      html: "<h1>Report</h1>",
      header_html: `<script>fetch("http://127.0.0.1:8080")</script><div style="font-size:9px;background:url(http://127.0.0.1:8080/h)">Title</div>`,
      footer_html: `<div onload="alert(1)" style="font-size:9px"><img src="http://127.0.0.1:8080/x">Page <span class="pageNumber"></span></div>`,
      preview_pages: [],
    });
    assert.equal(res.status, 200);
    assert.ok(captured);
    assert.equal(captured.headerHtml, `<div style="font-size: 9px">Title</div>`);
    assert.equal(captured.footerHtml, `<div style="font-size: 9px">Page <span class="pageNumber"></span></div>`);
  } finally {
    pdfDeps.render = real;
  }
});

test("buildBrowserArgs enforces loopback proxy bypass blocking and gates --no-sandbox on Linux", () => {
  const linuxDefault = buildBrowserArgs("/usr/bin/chromium", "/tmp/profile", {}, "linux");
  assert.ok(linuxDefault.includes("--headless=new"));
  assert.ok(linuxDefault.includes("--proxy-server=http://127.0.0.1:1"));
  assert.ok(linuxDefault.includes("--proxy-bypass-list=<-loopback>"));
  assert.ok(linuxDefault.includes("--disable-background-networking"));
  assert.ok(!linuxDefault.includes("--no-sandbox"), "Linux must not pass --no-sandbox by default");

  const linuxOptIn = buildBrowserArgs("/usr/bin/chromium", "/tmp/profile", { VESPER_PDF_NO_SANDBOX: "1" }, "linux");
  assert.ok(linuxOptIn.includes("--no-sandbox"));

  const linuxOptInTrue = buildBrowserArgs("/usr/bin/chromium", "/tmp/profile", { VESPER_PDF_NO_SANDBOX: "true" }, "linux");
  assert.ok(linuxOptInTrue.includes("--no-sandbox"));

  const linuxOptOut = buildBrowserArgs("/usr/bin/chromium", "/tmp/profile", { VESPER_PDF_NO_SANDBOX: "0" }, "linux");
  assert.ok(!linuxOptOut.includes("--no-sandbox"));

  const darwinWithEnv = buildBrowserArgs("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/tmp/profile", { VESPER_PDF_NO_SANDBOX: "1" }, "darwin");
  assert.ok(!darwinWithEnv.includes("--no-sandbox"), "macOS must never pass --no-sandbox");
  assert.ok(darwinWithEnv.includes("--proxy-bypass-list=<-loopback>"));

  const headlessShell = buildBrowserArgs("/opt/pw/headless_shell", "/tmp/profile", {}, "linux");
  assert.ok(headlessShell.includes("--headless"));
  assert.ok(!headlessShell.includes("--headless=new"));
});
