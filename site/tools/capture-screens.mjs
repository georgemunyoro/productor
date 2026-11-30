import { chromium } from '/Users/georgemunyoro/.npm/_npx/787f53666b8d4740/node_modules/playwright-core/index.mjs';
const out = process.argv[2];
const b = await chromium.launch({ executablePath: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless: true });
const scenes = [
  { name: 'workspace', vw: 1600, vh: 1000, js: '' },
  { name: 'review', vw: 1200, vh: 940, js: "__store.getState().selectChat('q2')", clip: '.main' },
  { name: 'inbox', vw: 1300, vh: 760, js: "__store.getState().selectView('inbox')", rect: { x: 251, y: 0, width: 1049, height: 700 } },
  { name: 'pulls', vw: 1600, vh: 1000, js: '', rect: { x: 251, y: 0, width: 1349, height: 600 } },
];
for (const scheme of ['light', 'dark']) for (const s of scenes) {
  const p = await b.newPage({ viewport: { width: s.vw, height: s.vh }, deviceScaleFactor: 2, colorScheme: scheme });
  await p.goto('http://localhost:1431/'); await p.waitForTimeout(1200);
  if (s.js) { await p.evaluate(s.js); await p.waitForTimeout(1000); }
  const opts = { path: `${out}/${s.name}-${scheme}.png` };
  if (s.rect) opts.clip = s.rect;
  if (s.clip) { const bx = await p.locator(s.clip).first().boundingBox(); opts.clip = bx; }
  await p.screenshot(opts); await p.close();
}
await b.close();
