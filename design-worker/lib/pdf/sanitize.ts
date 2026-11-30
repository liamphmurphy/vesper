// Strict HTML allowlist sanitizer for Chromium Page.printToPDF header/footer templates.
//
// Chromium renders headerTemplate and footerTemplate in a separate internal print
// document whose network requests are not intercepted by the main page's CDP Fetch
// gate and where script execution is not disabled by the main page's emulation flag.
// This sanitizer restricts header_html / footer_html to safe formatting markup,
// Chromium's built-in print template classes (pageNumber, totalPages, date, title,
// url), safe inline CSS without external references, and raster base64 data: images.

const ALLOWED_TAGS = new Set([
  "div",
  "span",
  "p",
  "b",
  "strong",
  "i",
  "em",
  "small",
  "br",
  "hr",
  "table",
  "thead",
  "tbody",
  "tr",
  "td",
  "th",
  "img",
]);

const VOID_TAGS = new Set(["br", "hr", "img"]);

// Elements whose raw text content must be discarded up to their first closing tag.
const DROP_RAW_CONTENT_TAGS = new Set([
  "script",
  "style",
  "iframe",
  "textarea",
  "title",
  "xmp",
  "noembed",
  "noframes",
  "noscript",
]);

// Foreign/container elements whose entire subtree (including nested same-name tags) must be discarded.
const DROP_SUBTREE_TAGS = new Set([
  "svg",
  "math",
  "object",
  "embed",
  "applet",
  "template",
  "frame",
  "frameset",
  "head",
]);

const NAMED_ENTITIES: Record<string, string> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  colon: ":",
  tab: "\t",
  newline: "\n",
  lpar: "(",
  rpar: ")",
  sol: "/",
  bsol: "\\",
  nbsp: " ",
};

const SAFE_CLASS_TOKEN_RE = /^[A-Za-z_-][A-Za-z0-9_-]*$/;
const SAFE_LANG_RE = /^[a-zA-Z]{2,3}(?:-[a-zA-Z0-9]{1,8})*$/;
const SAFE_DIM_RE = /^\d+(?:\.\d+)?(?:px|%)?$/i;
const SAFE_SPAN_RE = /^[1-9]\d{0,2}$/;
const SAFE_DATA_IMAGE_RE = /^data:image\/(png|jpeg|gif|webp);base64,([A-Za-z0-9+/=\s]+)$/i;
const SAFE_CSS_PROP_RE = /^[a-z-]+$/;
const BLOCKED_CSS_PROPS = new Set(["behavior", "-moz-binding", "src"]);
const DANGEROUS_CSS_RE =
  /(?:url|image-set|-webkit-image-set|cross-fade|expression)\s*\(|@import|@font-face|@charset|@namespace|-moz-binding|behavior\s*:|(?:https?|file|ftp|wss?|javascript|vbscript|data|blob)\s*:|\/\//i;

function isAsciiLetter(code: number): boolean {
  return (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
}

function isTagNameChar(code: number): boolean {
  return (
    isAsciiLetter(code) ||
    (code >= 48 && code <= 57) ||
    code === 45 || // -
    code === 58 || // :
    code === 95 // _
  );
}

function isAsciiWs(code: number): boolean {
  return code === 32 || code === 9 || code === 10 || code === 13 || code === 12;
}

function escapeAttr(val: string): string {
  return val
    .replace(/&/g, "&amp;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

function decodeHtmlEntities(input: string): string {
  return input
    .replace(/&#x([0-9a-fA-F]+);?/g, (_m, hex: string) => {
      const cp = Number.parseInt(hex, 16);
      if (!Number.isFinite(cp) || cp <= 0 || cp > 0x10ffff) return "";
      try {
        return String.fromCodePoint(cp);
      } catch {
        return "";
      }
    })
    .replace(/&#([0-9]+);?/g, (_m, dec: string) => {
      const cp = Number.parseInt(dec, 10);
      if (!Number.isFinite(cp) || cp <= 0 || cp > 0x10ffff) return "";
      try {
        return String.fromCodePoint(cp);
      } catch {
        return "";
      }
    })
    .replace(/&([a-zA-Z]+);/g, (m, name: string) => {
      const hit = NAMED_ENTITIES[name.toLowerCase()];
      return hit !== undefined ? hit : m;
    })
    .replace(/\0/g, "");
}

function normalizeCssForInspection(css: string): string {
  // Strip comments (and anything after an unclosed comment).
  let s = css.replace(/\/\*[\s\S]*?\*\//g, "");
  const unclosed = s.indexOf("/*");
  if (unclosed >= 0) s = s.slice(0, unclosed);
  // Decode CSS backslash escapes (\75 -> u, \r -> r, \<newline> -> "").
  s = s
    .replace(/\\\r?\n/g, "")
    .replace(/\\([0-9a-fA-F]{1,6})[ \t\r\n\f]?/g, (_m, hex: string) => {
      const cp = Number.parseInt(hex, 16);
      if (!Number.isFinite(cp) || cp <= 0 || cp > 0x10ffff) return "\ufffd";
      try {
        return String.fromCodePoint(cp);
      } catch {
        return "\ufffd";
      }
    })
    .replace(/\\([\s\S])/g, "$1");
  // Strip ASCII control characters other than space/tab.
  return s.replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "").toLowerCase();
}

function splitCssDeclarations(css: string): string[] {
  const out: string[] = [];
  let start = 0;
  let quote = "";
  for (let i = 0; i < css.length; i++) {
    const ch = css[i];
    if (quote) {
      if (ch === "\\" && i + 1 < css.length) {
        i++;
        continue;
      }
      if (ch === quote) quote = "";
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === ";") {
      out.push(css.slice(start, i));
      start = i + 1;
    }
  }
  out.push(css.slice(start));
  return out;
}

/** Sanitizes an inline CSS style attribute, rejecting external URLs, imports, and legacy script bindings. */
export function sanitizeInlineStyle(rawStyle: string): string {
  const decoded = decodeHtmlEntities(rawStyle);
  if (decoded.includes("/*")) {
    // Strip comments before splitting; drop anything after an unclosed comment.
    const unclosed = decoded.replace(/\/\*[\s\S]*?\*\//g, "");
    if (unclosed.includes("/*")) return "";
  }
  const safeDecls: string[] = [];
  for (const rawDecl of splitCssDeclarations(decoded)) {
    const decl = rawDecl.trim();
    if (!decl) continue;
    const colon = decl.indexOf(":");
    if (colon <= 0) continue;
    const prop = decl.slice(0, colon).trim().toLowerCase();
    const rawVal = decl.slice(colon + 1).trim();
    if (!prop || !rawVal) continue;
    if (!SAFE_CSS_PROP_RE.test(prop) || BLOCKED_CSS_PROPS.has(prop)) continue;
    // Reject braces, angle brackets, and backslash escapes in inline styles.
    if (/[{}<>\\]/.test(rawVal)) continue;
    const normalizedVal = normalizeCssForInspection(rawVal);
    if (DANGEROUS_CSS_RE.test(normalizedVal)) continue;
    // Strip any CSS comments from the emitted value and re-verify.
    const cleanedVal = rawVal.replace(/\/\*[\s\S]*?\*\//g, "").trim();
    if (!cleanedVal || cleanedVal.includes("/*") || DANGEROUS_CSS_RE.test(cleanedVal)) continue;
    safeDecls.push(`${prop}: ${cleanedVal}`);
  }
  return safeDecls.join("; ");
}

function sanitizeImgDataUri(rawSrc: string): string | null {
  const decoded = decodeHtmlEntities(rawSrc).replace(/[\x00-\x1f\x7f]/g, "").trim();
  const m = decoded.match(SAFE_DATA_IMAGE_RE);
  if (!m) return null;
  const subtype = m[1].toLowerCase();
  const b64 = m[2].replace(/\s+/g, "");
  if (!b64) return null;
  return `data:image/${subtype};base64,${b64}`;
}

function findRawClosingTagEnd(src: string, start: number, tagLower: string): number {
  const len = src.length;
  for (let i = start; i < len; i++) {
    const idx = src.indexOf("</", i);
    if (idx < 0) return len;
    const after = idx + 2;
    const endName = after + tagLower.length;
    if (endName <= len && src.slice(after, endName).toLowerCase() === tagLower) {
      if (endName === len || isAsciiWs(src.charCodeAt(endName)) || src[endName] === ">" || src[endName] === "/") {
        const gt = src.indexOf(">", endName);
        return gt < 0 ? len : gt + 1;
      }
    }
    i = after;
  }
  return len;
}

function skipSubtree(src: string, start: number, tagLower: string): number {
  const len = src.length;
  let depth = 1;
  let i = start;
  while (i < len && depth > 0) {
    const lt = src.indexOf("<", i);
    if (lt < 0) return len;
    if (src.startsWith("<!--", lt)) {
      const end = src.indexOf("-->", lt + 4);
      i = end < 0 ? len : end + 3;
      continue;
    }
    if (lt + 1 >= len) return len;
    const isClose = src[lt + 1] === "/";
    const nameStart = isClose ? lt + 2 : lt + 1;
    if (nameStart >= len || !isAsciiLetter(src.charCodeAt(nameStart))) {
      i = lt + 1;
      continue;
    }
    let nameEnd = nameStart;
    while (nameEnd < len && isTagNameChar(src.charCodeAt(nameEnd))) nameEnd++;
    const name = src.slice(nameStart, nameEnd).toLowerCase();
    const gt = src.indexOf(">", nameEnd);
    if (gt < 0) return len;
    const selfClosing = !isClose && gt > nameEnd && src[gt - 1] === "/";
    if (name === tagLower) {
      if (isClose) depth--;
      else if (!selfClosing) depth++;
    }
    i = gt + 1;
  }
  return i;
}

interface ParsedTag {
  attrs: Map<string, string>;
  endPos: number;
  selfClosing: boolean;
  closed: boolean;
}

function parseStartTagAttributes(src: string, pos: number): ParsedTag {
  const len = src.length;
  const attrs = new Map<string, string>();
  let selfClosing = false;
  let closed = false;

  while (pos < len) {
    while (pos < len && isAsciiWs(src.charCodeAt(pos))) pos++;
    if (pos >= len) break;
    if (src[pos] === ">") {
      pos++;
      closed = true;
      break;
    }
    if (src[pos] === "/") {
      if (pos + 1 < len && src[pos + 1] === ">") {
        selfClosing = true;
        pos += 2;
        closed = true;
        break;
      }
      pos++;
      continue;
    }

    const nameStart = pos;
    while (
      pos < len &&
      !isAsciiWs(src.charCodeAt(pos)) &&
      src[pos] !== "=" &&
      src[pos] !== ">" &&
      src[pos] !== "/"
    ) {
      pos++;
    }
    const attrName = src.slice(nameStart, pos).toLowerCase();
    while (pos < len && isAsciiWs(src.charCodeAt(pos))) pos++;

    let rawVal = "";
    if (pos < len && src[pos] === "=") {
      pos++;
      while (pos < len && isAsciiWs(src.charCodeAt(pos))) pos++;
      if (pos >= len) break;
      const ch = src[pos];
      if (ch === '"' || ch === "'") {
        pos++;
        const valStart = pos;
        const closeQuote = src.indexOf(ch, pos);
        if (closeQuote < 0) {
          // Unclosed quoted attribute -> malformed tag, bail out as unclosed.
          pos = len;
          break;
        }
        rawVal = src.slice(valStart, closeQuote);
        pos = closeQuote + 1;
      } else {
        const valStart = pos;
        while (pos < len && !isAsciiWs(src.charCodeAt(pos)) && src[pos] !== ">") {
          if (src[pos] === "/" && pos + 1 < len && src[pos + 1] === ">") break;
          pos++;
        }
        rawVal = src.slice(valStart, pos);
      }
    }

    if (attrName && !attrs.has(attrName)) {
      attrs.set(attrName, rawVal);
    }
  }

  return { attrs, endPos: pos, selfClosing, closed };
}

function buildSanitizedAttributes(tagLower: string, rawAttrs: Map<string, string>): string | null {
  const parts: string[] = [];

  if (tagLower === "img") {
    const rawSrc = rawAttrs.get("src");
    if (!rawSrc) return null;
    const safeSrc = sanitizeImgDataUri(rawSrc);
    if (!safeSrc) return null;
    parts.push(`src="${escapeAttr(safeSrc)}"`);

    const rawAlt = rawAttrs.get("alt");
    if (rawAlt !== undefined) {
      parts.push(`alt="${escapeAttr(decodeHtmlEntities(rawAlt))}"`);
    }
    for (const dimAttr of ["width", "height"] as const) {
      const rawDim = rawAttrs.get(dimAttr);
      if (rawDim !== undefined) {
        const val = decodeHtmlEntities(rawDim).trim();
        if (SAFE_DIM_RE.test(val)) {
          parts.push(`${dimAttr}="${escapeAttr(val)}"`);
        }
      }
    }
  }

  if (tagLower === "td" || tagLower === "th") {
    for (const spanAttr of ["colspan", "rowspan"] as const) {
      const rawSpan = rawAttrs.get(spanAttr);
      if (rawSpan !== undefined) {
        const val = decodeHtmlEntities(rawSpan).trim();
        if (SAFE_SPAN_RE.test(val)) {
          parts.push(`${spanAttr}="${val}"`);
        }
      }
    }
  }

  const rawClass = rawAttrs.get("class");
  if (rawClass !== undefined) {
    const tokens = decodeHtmlEntities(rawClass)
      .split(/\s+/)
      .filter((t) => SAFE_CLASS_TOKEN_RE.test(t));
    if (tokens.length > 0) {
      parts.push(`class="${escapeAttr(tokens.join(" "))}"`);
    }
  }

  const rawDir = rawAttrs.get("dir");
  if (rawDir !== undefined) {
    const dir = decodeHtmlEntities(rawDir).trim().toLowerCase();
    if (dir === "ltr" || dir === "rtl" || dir === "auto") {
      parts.push(`dir="${dir}"`);
    }
  }

  const rawLang = rawAttrs.get("lang");
  if (rawLang !== undefined) {
    const lang = decodeHtmlEntities(rawLang).trim();
    if (SAFE_LANG_RE.test(lang)) {
      parts.push(`lang="${escapeAttr(lang)}"`);
    }
  }

  const rawStyle = rawAttrs.get("style");
  if (rawStyle !== undefined) {
    const safeStyle = sanitizeInlineStyle(rawStyle);
    if (safeStyle) {
      parts.push(`style="${escapeAttr(safeStyle)}"`);
    }
  }

  return parts.length > 0 ? " " + parts.join(" ") : "";
}

/**
 * Sanitizes header_html / footer_html for Chromium's Page.printToPDF using a strict
 * element and attribute allowlist. Strips scripts, stylesheets, active/foreign elements,
 * event handlers, and all external URLs while preserving safe layout markup, inline
 * styles, Chromium print template classes, and raster base64 data: images.
 */
export function sanitizePrintTemplateHtml(input: string): string {
  const src = input.replace(/\0/g, "");
  const len = src.length;
  const openTags: string[] = [];
  let out = "";
  let i = 0;

  while (i < len) {
    const lt = src.indexOf("<", i);
    if (lt < 0) {
      out += src.slice(i).replace(/>/g, "&gt;");
      break;
    }
    if (lt > i) {
      out += src.slice(i, lt).replace(/>/g, "&gt;");
    }
    i = lt;

    // Strip HTML comments.
    if (src.startsWith("<!--", i)) {
      const end = src.indexOf("-->", i + 4);
      i = end < 0 ? len : end + 3;
      continue;
    }

    // Strip CDATA sections.
    if (src.startsWith("<![CDATA[", i)) {
      const end = src.indexOf("]]>", i + 9);
      i = end < 0 ? len : end + 3;
      continue;
    }

    // Strip declarations (<!DOCTYPE ...>) and processing instructions (<?...>).
    if (i + 1 < len && (src[i + 1] === "!" || src[i + 1] === "?")) {
      const gt = src.indexOf(">", i + 2);
      i = gt < 0 ? len : gt + 1;
      continue;
    }

    // Closing tag: </tagName ...>
    if (i + 1 < len && src[i + 1] === "/") {
      const nameStart = i + 2;
      let nameEnd = nameStart;
      while (nameEnd < len && isTagNameChar(src.charCodeAt(nameEnd))) nameEnd++;
      const tagLower = src.slice(nameStart, nameEnd).toLowerCase();
      const gt = src.indexOf(">", nameEnd);
      i = gt < 0 ? len : gt + 1;

      if (tagLower && ALLOWED_TAGS.has(tagLower) && !VOID_TAGS.has(tagLower)) {
        const stackIdx = openTags.lastIndexOf(tagLower);
        if (stackIdx >= 0) {
          for (let k = openTags.length - 1; k >= stackIdx; k--) {
            out += `</${openTags[k]}>`;
          }
          openTags.length = stackIdx;
        }
      }
      continue;
    }

    // Bare '<' not starting a tag name -> escape as text.
    if (i + 1 >= len || !isAsciiLetter(src.charCodeAt(i + 1))) {
      out += "&lt;";
      i++;
      continue;
    }

    // Start tag: <tagName ...>
    const nameStart = i + 1;
    let nameEnd = nameStart;
    while (nameEnd < len && isTagNameChar(src.charCodeAt(nameEnd))) nameEnd++;
    const tagLower = src.slice(nameStart, nameEnd).toLowerCase();

    const parsed = parseStartTagAttributes(src, nameEnd);
    i = parsed.endPos;

    if (!parsed.closed) {
      // Drop malformed/unclosed start tag.
      continue;
    }

    if (DROP_RAW_CONTENT_TAGS.has(tagLower)) {
      if (!parsed.selfClosing) {
        i = findRawClosingTagEnd(src, i, tagLower);
      }
      continue;
    }

    if (DROP_SUBTREE_TAGS.has(tagLower)) {
      if (!parsed.selfClosing) {
        i = skipSubtree(src, i, tagLower);
      }
      continue;
    }

    if (!ALLOWED_TAGS.has(tagLower)) {
      continue;
    }

    const attrStr = buildSanitizedAttributes(tagLower, parsed.attrs);
    if (attrStr === null) {
      // Tag failed required attribute validation (e.g. <img> without a safe raster data: URI).
      continue;
    }

    if (VOID_TAGS.has(tagLower)) {
      out += `<${tagLower}${attrStr}>`;
    } else if (parsed.selfClosing) {
      out += `<${tagLower}${attrStr}></${tagLower}>`;
    } else {
      out += `<${tagLower}${attrStr}>`;
      openTags.push(tagLower);
    }
  }

  for (let k = openTags.length - 1; k >= 0; k--) {
    out += `</${openTags[k]}>`;
  }

  return out;
}
