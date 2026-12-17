// Run with Playwright available to Node. No server or Vesper account required.
const assert = require('node:assert/strict');
const { pathToFileURL } = require('node:url');
const { join } = require('node:path');
const { chromium } = require('playwright');

// Composite translucent chips over their actual ancestors before testing the
// foreground. The raw role can pass on a plain surface and fail on a tint.
function lowContrastLabels() {
  const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  function paint(css) {
    ctx.fillStyle = css;
    ctx.fillRect(0, 0, 1, 1);
  }
  function luminance() {
    const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, (c) => c / 255).map((c) =>
      c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4,
    );
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  }
  const failures = [];
  for (const el of document.querySelectorAll(
    '.pill, .tag, .rail .n, .navstates .what, .callout .i, .sw .sample, .cr',
  )) {
    if (!el.clientHeight) continue;
    const layers = [];
    for (let node = el; node; node = node.parentElement)
      layers.unshift(getComputedStyle(node).backgroundColor);
    layers.forEach(paint);
    const bg = luminance();
    paint(getComputedStyle(el).color);
    const fg = luminance();
    const ratio = (Math.max(bg, fg) + 0.05) / (Math.min(bg, fg) + 0.05);
    if (ratio < (el.textContent === '▇' ? 3 : 4.5)) failures.push([el.textContent, ratio]);
  }
  return failures;
}

async function check(browser) {
  const page = await browser.newPage({ reducedMotion: 'reduce' });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('request', (request) => {
    if (/^https?:/.test(request.url())) errors.push(request.url());
  });
  const guide = pathToFileURL(join(__dirname, 'hig.html')).href;
  await page.goto(guide);
  const byId = (id) => page.locator('#' + id);
  const css = (selector, prop) =>
    page
      .locator(selector)
      .first()
      .evaluate((el, key) => getComputedStyle(el)[key], prop);
  for (const link of await page.locator('a[href]').all()) {
    const href = await link.getAttribute('href');
    assert.match(href, /^#[a-z][a-z0-9-]*$/, 'Guide links must work offline');
    assert.equal(await page.locator(href).count(), 1, 'Missing guide section ' + href);
  }
  const links = page.locator('.rail a');
  assert.equal(await links.count(), 17);
  for (const link of await links.all()) {
    await link.click();
    assert.equal(await link.getAttribute('href'), await page.evaluate(() => '#' + document.activeElement.id));
  }
  assert.equal(await page.locator('.navstates .row').count(), 6);
  assert.equal(await page.locator('.principle').count(), 6);
  assert.equal(await page.locator('.state').count(), 4);
  assert.equal(await page.locator('.check input').count(), 5);
  await page.keyboard.press('Control+k');
  await byId('find').fill('Color roles');
  assert(await byId('color').evaluate((el) => el === document.activeElement));
  for (const mode of ['light', 'dark']) {
    await byId('mode-' + mode).click();
    assert.deepEqual(await page.evaluate(lowContrastLabels), []);
    assert.equal(await page.locator('.sw').count(), 29);
    assert.equal(await page.locator('.sw details').count(), 16);
    assert.equal(await page.locator('.sw .mono').count(), 87);
    await page.locator('.sw summary').first().click();
    assert.match(await page.locator('.sw details').first().innerText(), /bg-sidebar/);
    assert.equal(
      await page.evaluate((m) => {
        const data = JSON.parse(document.getElementById('dusk').textContent)[m];
        return Array.from(document.querySelectorAll('.sw .name')).every(
          (el) =>
            getComputedStyle(el)
              .getPropertyValue('--' + el.textContent)
              .trim() === data[el.textContent][1],
        );
      }, mode),
      true,
    );
  }
  const chrome = await css('.chrome', 'height');
  assert.equal(chrome, '52px');
  await byId('zoom').press('End');
  assert.equal(await css('.spec', 'fontSize'), '39.2px');
  assert.equal(await css('.chrome', 'height'), chrome);
  assert(await byId('still').isChecked());
  await byId('toggle-rail').click();
  assert.equal(await css('#slide-demo .mrail', 'width'), '0px');
  assert.equal(await css('#slide-demo .mrail', 'transitionDuration'), '0s');
  await byId('still').uncheck();
  assert.match(await css('#slide-demo .mrail', 'transitionDuration'), /0.22s/);
  await byId('still').check();
  for (const button of await page.locator('[data-choice]').all()) {
    await button.click();
    const text = await byId('approval-result').innerText();
    assert(text.includes(await button.getAttribute('data-choice')));
    assert.match(text, /\d+:\d+/);
    assert(text.includes(text.includes('repository') ? 'liamphmurphy/vesper' : 'feat/hig-restructure'));
    assert.equal(await page.locator('[data-choice]:disabled').count(), 3);
    await byId('reset').press('Enter');
    assert(await button.evaluate((el) => el === document.activeElement));
  }
  const bars = page.locator('.bar');
  await bars.first().hover();
  assert.match(await byId('readout').innerText(), /31k tokens/);
  await page.mouse.move(0, 0);
  await bars.first().focus();
  for (let i = 0; i < 6; i++) {
    assert((await byId('readout').innerText()).includes('Turn ' + (i + 1)));
    assert.equal(await css('.bar:focus', 'outlineWidth'), '2px');
    await page.keyboard.press('Tab');
  }
  await byId('data').click();
  assert.equal(await page.locator('#values tbody tr').count(), 6);
  await byId('expand').click();
  assert(await page.locator('dialog').isVisible());
  await page.keyboard.press('Escape');
  await page.waitForSelector('main .rich');
  const download = page.waitForEvent('download');
  await byId('export').click();
  assert.equal((await download).suggestedFilename(), 'context-per-turn.csv');
  for (const id of ['retry', 'empty', 'discard']) {
    await byId(id).click();
    assert.equal(await byId(id).innerText(), 'Reset');
    await byId(id).click();
  }
  await byId('plat-linux').click();
  assert.equal(await css('#shell-demo .dots', 'display'), 'none');
  assert.equal(await css('#shell-demo .wm', 'display'), 'flex');
  await byId('plat-mac').click();
  assert.equal(await css('#shell-demo .dots', 'display'), 'flex');
  await page.goto(guide + '?platform=linux&mode=light');
  for (const width of [1280, 900, 760, 560, 390, 320]) {
    await page.setViewportSize({ width, height: 825 });
    assert(
      await page.evaluate(() =>
        ['body', 'main', '.doc'].every((s) => {
          const el = document.querySelector(s);
          return el.scrollWidth <= el.clientWidth;
        }),
      ),
      'Unexpected horizontal overflow at ' + width,
    );
  }
  assert.deepEqual(errors, []);
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  try {
    await check(browser);
    console.log('Desktop guide interactions passed');
  } finally {
    await browser.close();
  }
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
