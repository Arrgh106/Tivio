// Takes the README/docs screenshots from a local Tivio with demo data.
// See README.md in this folder for the setup (demo DB, mocks, Tivio).
//
//   npx -y -p playwright@1.59.0 node scripts/screenshots/capture.mjs
//
// Env: TIVIO_URL (default http://localhost:8080), OUT (default
// .github/assets/screenshots), ONLY (comma-separated page names).
import { createRequire } from 'node:module';
import { existsSync, mkdirSync } from 'node:fs';
import { delimiter, join } from 'node:path';

// `npx -p playwright` only puts the package's node_modules/.bin on PATH;
// find the package next to it (or in a local node_modules).
function loadPlaywright() {
  const dirs = [process.cwd(), ...(process.env.PATH || '').split(delimiter).map((d) => join(d, '..', '..'))];
  for (const dir of dirs) {
    if (existsSync(join(dir, 'node_modules', 'playwright', 'package.json'))) {
      return createRequire(join(dir, 'noop.js'))('playwright');
    }
  }
  throw new Error('playwright not found: run via `npx -y -p playwright@1.59.0 node …`');
}
const { chromium } = loadPlaywright();

const BASE = (process.env.TIVIO_URL || 'http://localhost:8080').replace(/\/$/, '');
const OUT = process.env.OUT || '.github/assets/screenshots';
const ONLY = process.env.ONLY ? process.env.ONLY.split(',') : null;
const EMAIL = 'anna@example.com';

const VIEWPORTS = {
  desktop: { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 },
  mobile: { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true },
};

// Page, path and the combinations worth showing (at most 12 images).
const SHOTS = [
  { name: 'overview', path: '/manage', variants: ['desktop-light', 'desktop-dark', 'mobile-light', 'mobile-dark'] },
  { name: 'sources', path: '/manage/quellen', variants: ['desktop-light', 'desktop-dark', 'mobile-light'] },
  {
    // Status, accesses (mine / distributed / free) and profiles of the owner.
    name: 'source-detail',
    path: '/manage/quellen/00000000-0000-4000-b000-00000000b001',
    variants: ['desktop-light', 'desktop-dark'],
    fullPage: true,
  },
  // Ben's Plex, waiting for the admin.
  { name: 'admin-submissions', path: '/manage/verwaltung/einreichungen', variants: ['desktop-light'] },
  {
    // The admin grants accesses of an accepted source to accounts.
    name: 'admin-source',
    path: '/manage/verwaltung/quellen/00000000-0000-4000-b000-00000000b001',
    variants: ['desktop-light'],
    fullPage: true,
  },
  {
    // The grandparents' account: granted sources and its profiles.
    name: 'admin-account-sources',
    path: '/manage/verwaltung/konten/00000000-0000-4000-a000-00000000a002/quellen',
    variants: ['desktop-light'],
    fullPage: true,
  },
];

async function login(page) {
  await page.goto(`${BASE}/manage/anmelden`);
  await page.fill('#email', EMAIL);
  await page.fill('#password', 'demo-password');
  await Promise.all([page.waitForURL(`${BASE}/manage`), page.click('button[type=submit]')]);
}

mkdirSync(OUT, { recursive: true });
const browser = await chromium.launch();
try {
  for (const shot of SHOTS) {
    if (ONLY && !ONLY.includes(shot.name)) continue;
    for (const variant of shot.variants) {
      const [device, scheme] = variant.split('-');
      const context = await browser.newContext({ ...VIEWPORTS[device], colorScheme: scheme, locale: 'de-DE' });
      const page = await context.newPage();
      await login(page);
      const response = await page.goto(`${BASE}${shot.path}`, { waitUntil: 'networkidle' });
      if (!response.ok()) throw new Error(`${shot.path}: HTTP ${response.status()}`);
      // Error and warning banners mean the demo setup is incomplete.
      const alerts = await page.locator('.alert-danger, .alert-warning').count();
      if (alerts > 0) throw new Error(`${shot.path} (${variant}): ${alerts} alert(s) on the page`);
      // The Inter web font must be in before the picture is taken.
      await page.evaluate(() => document.fonts.ready);
      const file = join(OUT, `${shot.name}-${variant}.png`);
      await page.screenshot({ path: file, fullPage: !!shot.fullPage, animations: 'disabled', caret: 'hide' });
      console.log(file);
      await context.close();
    }
  }
} finally {
  await browser.close();
}
