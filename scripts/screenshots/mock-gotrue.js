// Minimal GoTrue stand-in for the screenshots only (never for real use).
// Accepts any password and signs HS256 access tokens with the demo
// JWT_SECRET below; the e-mail address decides the user id (see seed-demo.sql).
// Admin calls answer with plausible no-ops so a stray click does not error.
//
//   node scripts/screenshots/mock-gotrue.js   (listens on 127.0.0.1:8091)
const http = require('http');
const crypto = require('crypto');

const PORT = Number(process.env.MOCK_GOTRUE_PORT || 8091);
const SECRET = 'local-dev-jwt-secret-with-32-characters';
const ANNA = '00000000-0000-4000-a000-00000000a001';
const USERS = {
  'anna@example.com': ANNA,
  'grosseltern@example.com': '00000000-0000-4000-a000-00000000a002',
  'nachbarn@example.com': '00000000-0000-4000-a000-00000000a003',
  'ben@example.com': '00000000-0000-4000-a000-00000000a004',
};

const b64 = (o) => Buffer.from(JSON.stringify(o)).toString('base64url');

function jwt(user) {
  const now = Math.floor(Date.now() / 1000);
  const head = b64({ alg: 'HS256', typ: 'JWT' });
  const body = b64({ sub: user, aud: 'authenticated', role: 'authenticated', exp: now + 3600 });
  const sig = crypto.createHmac('sha256', SECRET).update(`${head}.${body}`).digest('base64url');
  return `${head}.${body}.${sig}`;
}

function tokens(user) {
  const now = Math.floor(Date.now() / 1000);
  return {
    access_token: jwt(user),
    // The refresh token carries the user id so a refresh keeps the account.
    refresh_token: `r.${user}.${now}`,
    expires_in: 3600,
    expires_at: now + 3600,
    token_type: 'bearer',
    user: { id: user },
  };
}

function json(res, status, body) {
  res.writeHead(status, { 'content-type': 'application/json' });
  res.end(JSON.stringify(body));
}

http
  .createServer((req, res) => {
    let raw = '';
    req.on('data', (chunk) => {
      raw += chunk;
    });
    req.on('end', () => {
      let body = {};
      try {
        body = JSON.parse(raw || '{}');
      } catch (e) {
        // keep {}
      }
      const url = req.url;
      if (url.startsWith('/token?grant_type=password')) {
        json(res, 200, tokens(USERS[(body.email || '').toLowerCase()] || ANNA));
      } else if (url.startsWith('/token?grant_type=refresh_token')) {
        const user = String(body.refresh_token || '').split('.')[1];
        json(res, 200, tokens(Object.values(USERS).includes(user) ? user : ANNA));
      } else if (req.method === 'POST' && url === '/admin/users') {
        json(res, 200, { id: crypto.randomUUID(), email: body.email });
      } else if (req.method === 'POST' && url === '/admin/generate_link') {
        json(res, 200, { hashed_token: crypto.randomBytes(28).toString('hex') });
      } else if (url.startsWith('/admin/users/')) {
        json(res, 200, { id: url.split('/').pop() });
      } else if (req.method === 'POST' && url === '/verify') {
        json(res, 200, tokens(ANNA));
      } else if (req.method === 'PUT' && url === '/user') {
        json(res, 200, { id: ANNA });
      } else {
        res.writeHead(204);
        res.end();
      }
    });
  })
  .listen(PORT, '127.0.0.1', () => console.log(`mock GoTrue on http://127.0.0.1:${PORT}`));
