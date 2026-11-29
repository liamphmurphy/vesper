// Renders the Dusk Prism menu bar (tray) template icons into macos/Resources/tray/,
// which build-app.sh copies into the app. All variants are black-on-transparent
// template images so macOS tints them cleanly for light/dark menu bars and wallpaper
// vibrancy; the top-right red attention dot is composited live by MenuBarController.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

// @resvg/resvg-js comes from design-worker/node_modules (run `npm ci` in design-worker/ first).
const { Resvg } = createRequire(import.meta.url)("../../design-worker/node_modules/@resvg/resvg-js");

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const outDir = path.resolve(__dirname, "..", "Resources", "tray");

// Dusk Prism monochrome silhouette positioned slightly left-of-center so the
// top-right attention dot at (17.6, 4.4) sits in a clean open pocket.
const LEFT_FACET = "9.6,2.8 9.6,19.2 3.2,10.6";
const LEFT_FACET_INSET = "9.6,3.6 9.6,18.4 3.8,10.6";
const RIGHT_FACET = "11.2,4.1 16.5,10.6 11.2,17.9";

const icons = {
  // Running: solid left facet + hollow stroked right facet.
  trayTemplate: `<polygon points="${LEFT_FACET}" fill="#000"/><polygon points="${RIGHT_FACET}" fill="none" stroke="#000" stroke-width="1.6" stroke-linejoin="round"/>`,
  // Starting / downloading / stopped: hollow outline prism (both facets stroked cleanly).
  trayStartingTemplate: `<polygon points="${LEFT_FACET_INSET}" fill="none" stroke="#000" stroke-width="1.35" stroke-linejoin="round"/><polygon points="${RIGHT_FACET}" fill="none" stroke="#000" stroke-width="1.35" stroke-linejoin="round"/>`,
  // Error / degraded: dimmed template prism (paired with the live red dot in MenuBarController).
  trayErrorTemplate: `<g opacity="0.45"><polygon points="${LEFT_FACET}" fill="#000"/><polygon points="${RIGHT_FACET}" fill="none" stroke="#000" stroke-width="1.6" stroke-linejoin="round"/></g>`,
};

fs.mkdirSync(outDir, { recursive: true });
for (const stale of ["trayError.png", "trayError@2x.png"]) {
  fs.rmSync(path.join(outDir, stale), { force: true });
}
for (const [name, body] of Object.entries(icons)) {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 22 22">${body}</svg>`;
  for (const [suffix, size] of [["", 22], ["@2x", 44]]) {
    const png = new Resvg(svg, { fitTo: { mode: "width", value: size } }).render().asPng();
    fs.writeFileSync(path.join(outDir, `${name}${suffix}.png`), png);
  }
}
console.log(`Wrote tray icons to ${outDir}`);
