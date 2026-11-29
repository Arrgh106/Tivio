// Gateway stand-in for the screenshots only: answers the Supabase calls of the
// sync-data pages (overview counters, add-ons, plugins, progress, library)
// with demo data, plus a tiny Jellyfin server for the source edit page.
// Shapes follow the wiremock fixtures in services/tivio/tests/web_*.rs.
//
//   node scripts/screenshots/mock-gateway.js
//     Gateway      http://127.0.0.1:8092  (GATEWAY_URL)
//     Jellyfin  http://localhost:8096  (internal address of the demo source)
const fs = require('fs');
const http = require('http');
const path = require('path');

const GATEWAY_PORT = Number(process.env.MOCK_GATEWAY_PORT || 8092);
const JELLYFIN_PORT = Number(process.env.MOCK_JELLYFIN_PORT || 8096);
const MINUTE = 60 * 1000;
const now = () => Date.now();

const PROFILES = [
  { profile_index: 1, name: 'Anna', avatar_color_hex: '#8B7CFF', avatar_id: 'avatar_linear_woman_teal', uses_primary_addons: false, uses_primary_plugins: false },
  { profile_index: 2, name: 'Ben', avatar_color_hex: '#1E88E5', avatar_id: 'avatar_linear_man_navy', uses_primary_addons: false, uses_primary_plugins: false },
  { profile_index: 3, name: 'Kinder', avatar_color_hex: '#F4511E', avatar_id: 'avatar_linear_woman_yellow', uses_primary_addons: false, uses_primary_plugins: false },
];

// The avatar catalog of migration 5 and its images from assets/avatars
// (what `tivio up` uploads to the public bucket).
const ROOT = path.join(__dirname, '..', '..');
const AVATAR_DIR = path.join(ROOT, 'assets', 'avatars');
const CATALOG = (() => {
  const sql = fs.readFileSync(path.join(ROOT, 'database', 'migrations', '00000000000005_avatar_catalog.sql'), 'utf8');
  const row = /\('([^']+)', '([^']+)', '([^']+)', '([^']+)', (\d+), (true|false), '[^']*', '([^']*)'\)/g;
  const entries = [];
  for (let m; (m = row.exec(sql)); ) {
    entries.push({ id: m[1], display_name: m[2], storage_path: m[3], category: m[4], sort_order: Number(m[5]), is_active: m[6] === 'true', bg_color: m[7] });
  }
  return entries
    .filter((e) => e.is_active)
    .sort((a, b) => a.category.localeCompare(b.category) || a.sort_order - b.sort_order);
})();

const addon = (profile, n, name, host, enabled = true) => ({
  id: `0000000${profile}-0000-4000-c000-00000000000${n}`,
  url: `https://${host}.example.com/manifest.json`,
  name,
  enabled,
  sort_order: n,
  managed_by: null,
  profile_id: profile,
});
// Tivio's own managed add-on: the add-ons page hides it, the apps use it.
const managed = (profile) => ({
  id: `0000000${profile}-0000-4000-c000-000000000009`,
  url: `https://tivio.example.com/addon/demo-key-${profile}/manifest.json`,
  name: 'Tivio',
  enabled: true,
  sort_order: 9,
  managed_by: 'tivio',
  profile_id: profile,
});
const ADDONS = {
  1: [
    addon(1, 0, 'Filmkatalog', 'catalog'),
    addon(1, 1, 'Serienkatalog', 'series'),
    addon(1, 2, 'Untertitel', 'subtitles'),
    addon(1, 3, 'Trailer', 'trailers'),
    addon(1, 4, 'Anime-Katalog', 'anime', false),
    managed(1),
  ],
  2: [addon(2, 0, 'Filmkatalog', 'catalog'), addon(2, 1, 'Serienkatalog', 'series'), addon(2, 2, 'Untertitel', 'subtitles'), managed(2)],
  3: [addon(3, 0, 'Kinderkatalog', 'kids'), addon(3, 1, 'Untertitel', 'subtitles'), managed(3)],
};

const PLUGINS = {
  1: [
    { id: '00000001-0000-4000-d000-000000000000', url: 'https://plugins.example.com/repo.json', name: 'Demo-Plugins', enabled: true, sort_order: 0, managed_by: null, repo_type: 'nuvio', profile_id: 1 },
    { id: '00000001-0000-4000-d000-000000000001', url: 'https://scrapers.example.com/repo.json', name: 'Beispiel-Repo', enabled: true, sort_order: 1, managed_by: null, repo_type: 'nuvio', profile_id: 1 },
  ],
  2: [{ id: '00000002-0000-4000-d000-000000000000', url: 'https://plugins.example.com/repo.json', name: 'Demo-Plugins', enabled: true, sort_order: 0, managed_by: null, repo_type: 'nuvio', profile_id: 2 }],
  3: [],
};

const OVERVIEW = {
  addons: { 1: 6, 2: 4, 3: 3 },
  plugins: { 1: 2, 2: 1, 3: 0 },
  library_items: { 1: 24, 2: 11, 3: 17 },
  watch_progress: { 1: 5, 2: 3, 3: 4 },
  watched_items: { 1: 312, 2: 148, 3: 96 },
  profiles: {},
};

function progress(profile) {
  const rows = [
    ['tt0133093', 'movie', null, null, 42, 136, 30],
    ['tt0903747', 'series', 2, 5, 31, 47, 300],
    ['tt0816692', 'movie', null, null, 95, 169, 1500],
    ['tt0475784', 'series', 1, 3, 12, 58, 2900],
    ['tt0110912', 'movie', null, null, 61, 154, 5000],
  ].slice(0, OVERVIEW.watch_progress[profile] || 0);
  return rows.map(([id, type, season, episode, pos, dur, ago], i) => ({
    id: `p${profile}-${i}`,
    progress_key: season ? `${id}_s${season}e${episode}` : id,
    content_id: id,
    content_type: type,
    video_id: season ? `${id}:${season}:${episode}` : id,
    season,
    episode,
    position: pos * MINUTE,
    duration: dur * MINUTE,
    last_watched: now() - ago * MINUTE,
    profile_id: profile,
  }));
}

const TITLES = [
  'Die Reise zum Mond', 'Nordlicht', 'Das Haus am See', 'Sternenstaub', 'Der letzte Sommer',
  'Wellenreiter', 'Im Schatten der Berge', 'Stadt der Lichter', 'Die Erfinder', 'Kleine Helden',
  'Waldgeschichten', 'Ozeanblau', 'Der Leuchtturm', 'Zeitreise', 'Abenteuer im Garten',
  'Die Bücherdiebin', 'Mondscheinsonate', 'Polarstern', 'Das Geheimnis der Insel', 'Ferienlager',
  'Morgenrot', 'Die Seilbahn', 'Sommerwind', 'Der Fuchs',
];

function library(profile) {
  return TITLES.slice(0, OVERVIEW.library_items[profile] || 0).map((name, i) => ({
    id: `lib-${profile}-${i}`,
    content_id: `tt${String(9000000 + i * 37).padStart(7, '0')}`,
    content_type: i % 3 === 0 ? 'series' : 'movie',
    name,
    poster: null,
    poster_shape: 'POSTER',
    added_at: now() - (i + 1) * 26 * 60 * MINUTE,
    profile_id: profile,
  }));
}

// Only the number matters for the overview; the collections page is not shot.
function collections(profile) {
  const names = profile === 3 ? ['Zeichentrick', 'Tierfilme'] : ['Lieblingsfilme', 'Wochenende', 'Dokus'];
  return names.map((title, i) => ({ id: `c${profile}-${i}`, title, folders: [] }));
}

function sessions() {
  const at = (minutes) => new Date(now() - minutes * MINUTE).toISOString();
  return [
    { session_id: 's0', created_at: at(2), last_active_at: at(0), client_name: 'Tivio', platform: 'web', is_current: true },
    { session_id: 's1', created_at: at(90 * 1440), last_active_at: at(14), client_name: 'Nuvio TV', client_version: '1.4.0', platform: 'android-tv', device_name: 'Wohnzimmer', is_current: false },
    { session_id: 's2', created_at: at(40 * 1440), last_active_at: at(180), client_name: 'Nuvio Mobile', client_version: '1.4.0', platform: 'ios', device_name: 'iPhone', is_current: false },
  ];
}

const RPC = {
  sync_pull_profiles: () => PROFILES,
  get_avatar_catalog: () => CATALOG,
  // The profile dialog's write: answers like the RPC, nothing is stored.
  sync_patch_profile: (a) => [{ ...(PROFILES.find((p) => p.profile_index === a.p_profile_id) || {}), uses_primary_addons: !!a.p_uses_primary_addons }],
  get_sync_overview: () => OVERVIEW,
  list_my_sessions: sessions,
  sync_pull_collections: (a) => [{ profile_id: a.p_profile_id, collections_json: collections(a.p_profile_id || 1), updated_at: null }],
  sync_pull_watch_progress: (a) => progress(a.p_profile_id || 1),
  sync_pull_library: (a) => ((a.p_offset || 0) > 0 ? [] : library(a.p_profile_id || 1)),
  sync_pull_watched_items: () => [],
};

function json(res, status, body, headers = {}) {
  res.writeHead(status, { 'content-type': 'application/json', ...headers });
  res.end(JSON.stringify(body));
}

// PostgREST filters as the Tivio client sends them: user_id=eq.…&profile_id=eq.N
function tableRows(table, params) {
  const profile = Number((params.get('profile_id') || 'eq.1').replace('eq.', ''));
  let rows = (table === 'addons' ? ADDONS : table === 'plugins' ? PLUGINS : {})[profile] || [];
  if (params.get('managed_by') === 'is.null') rows = rows.filter((r) => r.managed_by === null);
  return rows;
}

http
  .createServer((req, res) => {
    let raw = '';
    req.on('data', (chunk) => {
      raw += chunk;
    });
    req.on('end', () => {
      const url = new URL(req.url, 'http://gateway');
      let args = {};
      try {
        args = JSON.parse(raw || '{}');
      } catch (e) {
        // keep {}
      }
      const rpc = url.pathname.match(/^\/rest\/v1\/rpc\/([a-z0-9_]+)$/);
      if (rpc) {
        const handler = RPC[rpc[1]];
        // Writes (sync_push_…, sync_delete_…) succeed without changing anything.
        return json(res, 200, handler ? handler(args) : null);
      }
      const table = url.pathname.match(/^\/rest\/v1\/([a-z0-9_]+)$/);
      if (table && req.method === 'GET') {
        const rows = tableRows(table[1], url.searchParams);
        if ((req.headers.prefer || '').includes('count=exact')) {
          return json(res, 200, rows.slice(0, 1), { 'content-range': `0-0/${rows.length}` });
        }
        return json(res, 200, rows);
      }
      if (url.pathname.startsWith('/functions/v1/')) return json(res, 200, {});
      const avatar = url.pathname.match(/^\/storage\/v1\/object\/public\/avatars\/([A-Za-z0-9_.-]+\.png)$/);
      if (avatar && fs.existsSync(path.join(AVATAR_DIR, avatar[1]))) {
        res.writeHead(200, { 'content-type': 'image/png' });
        return res.end(fs.readFileSync(path.join(AVATAR_DIR, avatar[1])));
      }
      return json(res, 404, { message: 'not mocked' });
    });
  })
  .listen(GATEWAY_PORT, '127.0.0.1', () => console.log(`mock gateway on http://127.0.0.1:${GATEWAY_PORT}`));

// Jellyfin: the users the source edit page offers for a profile's access.
function jellyfin(req, res) {
  const path = req.url.split('?')[0];
  if (path === '/Users') {
    return json(res, 200, [
      { Id: 'jf-user-anna', Name: 'anna' },
      { Id: 'jf-user-ben', Name: 'ben' },
      { Id: 'jf-user-kinder', Name: 'kinder' },
      { Id: 'jf-user-grosseltern', Name: 'grosseltern' },
    ]);
  }
  if (path === '/System/Info' || path === '/System/Info/Public') {
    return json(res, 200, { ServerName: 'Jellyfin', Version: '10.10.7', Id: 'demo-server' });
  }
  return json(res, 404, {});
}
// "localhost" may resolve to either loopback address.
http.createServer(jellyfin).listen(JELLYFIN_PORT, '127.0.0.1');
http
  .createServer(jellyfin)
  .on('error', () => {})
  .listen(JELLYFIN_PORT, '::1', () => console.log(`mock Jellyfin on http://localhost:${JELLYFIN_PORT}`));
