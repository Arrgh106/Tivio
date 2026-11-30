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
// Who takes a picture: Anna (an account), Root (the administration) or
// nobody (login and setup pages).
const LOGINS = {
  anna: { name: 'anna@example.com', password: 'demo-password', home: '/manage' },
  root: { name: 'root', password: 'demo-root-password', home: '/manage/verwaltung' },
};

const VIEWPORTS = {
  desktop: { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 },
  mobile: { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true },
};

// Page, path, who takes it and the combinations worth showing.
const SHOTS = [
  { name: 'overview', path: '/manage', as: 'anna', variants: ['desktop-light', 'desktop-dark', 'mobile-light', 'mobile-dark'] },
  { name: 'sources', path: '/manage/quellen', as: 'anna', variants: ['desktop-light', 'desktop-dark', 'mobile-light'] },
  {
    // Status, accesses (mine / distributed / free) and profiles of the owner.
    name: 'source-detail',
    path: '/manage/quellen/00000000-0000-4000-b000-00000000b003',
    as: 'anna',
    variants: ['desktop-light', 'desktop-dark'],
    fullPage: true,
  },
  // The login page: e-mail of an account, or Root's user name.
  { name: 'login', path: '/manage/anmelden', as: null, variants: ['desktop-light', 'mobile-dark'] },
  // Only while no Root exists (see README.md).
  { name: 'setup', path: '/manage/einrichtung', as: null, variants: ['desktop-light', 'desktop-dark', 'mobile-light'], only: true },
  // Root's start page.
  { name: 'admin-overview', path: '/manage/verwaltung', as: 'root', variants: ['desktop-light', 'desktop-dark', 'mobile-light', 'mobile-dark'] },
  // Root's and the accounts' sources.
  { name: 'admin-sources', path: '/manage/verwaltung/quellen', as: 'root', variants: ['desktop-light', 'desktop-dark', 'mobile-light'] },
  // Ben's Plex, waiting for Root.
  { name: 'admin-submissions', path: '/manage/verwaltung/einreichungen', as: 'root', variants: ['desktop-light'] },
  {
    // Root's Jellyfin: accesses granted to accounts.
    name: 'admin-source',
    path: '/manage/verwaltung/quellen/00000000-0000-4000-b000-00000000b001',
    as: 'root',
    variants: ['desktop-light', 'desktop-dark'],
    fullPage: true,
  },
  {
    // The grandparents' account: granted sources and its profiles.
    name: 'admin-account-sources',
    path: '/manage/verwaltung/konten/00000000-0000-4000-a000-00000000a002/quellen',
    as: 'root',
    variants: ['desktop-light'],
    fullPage: true,
  },
];

async function login(page, who) {
  const { name, password, home } = LOGINS[who];
  await page.goto(`${BASE}/manage/anmelden`);
  await page.fill('#email', name);
  await page.fill('#password', password);
  await Promise.all([page.waitForURL(`${BASE}${home}`), page.click('button[type=submit]')]);
}

mkdirSync(OUT, { recursive: true });
const browser = await chromium.launch();
try {
  for (const shot of SHOTS) {
    if (ONLY ? !ONLY.includes(shot.name) : shot.only) continue;
    for (const variant of shot.variants) {
      const [device, scheme] = variant.split('-');
      const context = await browser.newContext({ ...VIEWPORTS[device], colorScheme: scheme, locale: 'de-DE' });
      const page = await context.newPage();
      if (shot.as) await login(page, shot.as);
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
