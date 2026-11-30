# Screenshots

The pictures in `.github/assets/screenshots/` come from a local Tivio with
made-up data only: Root (`root` / `demo-root-password`), the account
`anna@example.com` with the profiles Anna, Ben and Kinder, the accounts
`ben@example.com`, `grosseltern@example.com` and `nachbarn@example.com`, and
the sources Jellyfin (Root's), Plex (Ben's) and IPTV (Anna's) at
`*.example.com`. Never take them from a real installation. The account pages
are taken as Anna, the administration as Root.

| File | Purpose |
| --- | --- |
| `seed-demo.sql` | Root, demo accounts and profiles (most with a catalog avatar); Root's Jellyfin and Anna's accepted IPTV with accesses granted to Anna, the grandparents and the neighbours; Ben's Plex, submitted with a pool of accesses (run on an empty database) |
| `mock-gotrue.js` | GoTrue stand-in on `127.0.0.1:8091`: any password, HS256 tokens, user id by e-mail |
| `mock-gateway.js` | gateway stand-in on `127.0.0.1:8092` (sync data: profiles, add-ons, plugins, counters, progress, library; the avatar catalog of migration 5 and its images from `assets/avatars`) and a Jellyfin stand-in on `localhost:8096` (user list) |
| `capture.mjs` | Logs in with Playwright (as Anna or as Root, per picture) and writes the PNGs |

## Run

From the repository root, in Git Bash. Docker, Node.js and Rust are needed.

```bash
# 1. A second, empty test database (leaves tivio-testdb alone)
export TIVIO_TESTDB_NAME=tivio-demodb TIVIO_TESTDB_PORT=55433
services/tivio/scripts/test-db.sh up
MSYS_NO_PATHCONV=1 docker exec -i tivio-demodb \
  psql -v ON_ERROR_STOP=1 -U supabase_admin -d postgres < scripts/screenshots/seed-demo.sql

# 2. The mocks (each in its own terminal, or with &)
node scripts/screenshots/mock-gotrue.js &
node scripts/screenshots/mock-gateway.js &

# 3. Tivio against the demo database and the mocks
(cd services/tivio && \
  DATABASE_URL=postgres://tivio_app:test@127.0.0.1:55433/postgres \
  JWT_SECRET=local-dev-jwt-secret-with-32-characters \
  GOTRUE_URL=http://127.0.0.1:8091 GATEWAY_URL=http://127.0.0.1:8092 \
  ANON_KEY=demo-anon SERVICE_ROLE_KEY=demo-service \
  TIVIO_SECRET_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff \
  TIVIO_PUBLIC_URL=http://localhost:8080 TIVIO_LISTEN=127.0.0.1:8080 \
  TIVIO_PROXY_HOPS=0 TIVIO_ALLOW_PRIVATE_SOURCES=true \
  cargo run) &

# 4. Capture (desktop 1440×900 at 1x, phone 390×844 at 2x; light and dark)
npx -y -p playwright@1.59.0 node scripts/screenshots/capture.mjs
#   first run on a machine: npx -y playwright@1.59.0 install chromium
#   one page only:          ONLY=overview npx -y -p playwright@1.59.0 node scripts/screenshots/capture.mjs
```

The setup page (`ONLY=setup`) only exists while there is no Root: delete
the Root row (`DELETE FROM tivio_private.root_account;`), restart Tivio, take
that picture, then insert the row of `seed-demo.sql` again and restart.

`capture.mjs` stops with an error when a page does not answer `200` or shows
an error or warning banner, so a broken setup cannot slip into the pictures.
Look at every picture before committing it anyway.

Notes:

- `TIVIO_SECRET_KEY` must be the demo key above: the sealed credentials in
  `seed-demo.sql` are encrypted with it.
- `TIVIO_PUBLIC_URL` is `http://localhost:8080` because Tivio checks the
  `Origin` of form posts against it, and the browser accepts the `Secure`
  session cookie on `localhost`.
- The Jellyfin source's internal address `http://localhost:8096` points at
  the Jellyfin stand-in in `mock-gateway.js`; it lists the server's users on the
  source page.

## Clean up

```bash
kill %1 %2 %3        # or stop the mocks and Tivio (tivio.exe) by hand
TIVIO_TESTDB_NAME=tivio-demodb services/tivio/scripts/test-db.sh down
```
