# How the deployment works

Developer notes on the Tivio deployment. The user documentation lives on the
website: [arrgh106.github.io/Tivio](https://arrgh106.github.io/Tivio/)
([Architecture](https://arrgh106.github.io/Tivio/reference/architecture/),
German: [Architektur](https://arrgh106.github.io/Tivio/de/reference/architecture/)).

Tivio runs as a single Docker Compose deployment (project `tivio`). The diagram
below shows how requests move through the services, where data is stored, and
which ports the server uses.

```text
HTTPS browser/client --> Bundled Caddy or existing reverse proxy
                          +-- Tivio gateway (Caddy)
                                +-- /, /manage, /addon --> Tivio (web UI + add-on)
                                +-- API routes --> Kong API gateway
                                                     +-- Auth
                                                     +-- PostgREST --> PostgreSQL
                                                     +-- Storage ---> PostgreSQL + local files
                                                     +-- Edge Runtime --> Edge Functions

Local browser --+--> Tivio (localhost:3000)
                +--> Kong API gateway (localhost:8000)

SSH tunnel ------------> Kong localhost route --> Studio (optional)
                                                  +-- postgres-meta

./tivio commands
    +-- migrations ------------> PostgreSQL
    +-- tivio_app password ----> PostgreSQL
    +-- backup and restore ----> PostgreSQL + local files
```

## Names

| What | New installations | Upgraded from Nuvio self-host |
| --- | --- | --- |
| Launcher | `./tivio` | `./nuvio` still forwards to `./tivio` for one release and prints a notice on stderr |
| Settings in `.env` | `TIVIO_*` | `NUVIO_*` lines are renamed to `TIVIO_*` on the first run of `./tivio` (the old file is kept as `.env.bak-<time>`) |
| Compose project and containers | `tivio`, containers `tivio-<service>-1` | same; the old `nuvio-<service>-1` containers are removed on the first run |
| Docker volumes | `tivio_*` (`TIVIO_VOLUME_PREFIX=tivio`) | `nuvio_*` (`TIVIO_VOLUME_PREFIX=nuvio`), no data is copied |
| External-proxy network | `tivio-proxy` (`TIVIO_PROXY_NETWORK`) | `nuvio-proxy` |
| Gateway aliases on that network | `tivio-gateway` | `tivio-gateway` and, for one release, `nuvio-gateway` |
| Backup folders | `backups/tivio-<time>-<id>` | `backups/nuvio-…` are still restored |

Names the Nuvio apps rely on do not change: the Supabase functions, tables and
migrations in `database/`, the Edge Function paths, the discovery endpoint
`/.well-known/nuvio`, and app values such as `NUVIO_SYNC` and `NUVIO_CLIENTS`.

## Request flow

The Nuvio apps use one backend URL for sign-in, synchronization, file storage,
and supporting functions. A local deployment serves the Tivio web interface at
`http://localhost:3000` and the backend at `http://localhost:8000`.

Supported clients fetch public connection settings from
`/.well-known/nuvio`. The request does not require authentication.

With HTTPS, a browser that opens the public backend URL is redirected to the
Tivio web interface under `/manage`; `/addon` serves Tivio's add-on to the
apps. Supabase API paths go to Kong instead. In bundled mode, Tivio's Caddy
container terminates HTTPS. In external-proxy mode, the server's existing
proxy terminates HTTPS and sends all traffic through Tivio's gateway, on
`127.0.0.1:${TIVIO_PROXY_PORT}` (default `8080`) or as `tivio-gateway:80` on
the shared proxy network.

Tivio is one Rust service (`services/tivio`, image `ghcr.io/arrgh106/tivio`)
that connects to PostgreSQL as its own `tivio_app` role (schema `tivio`, not
published through PostgREST), uses GoTrue for sign-in and account
administration, and reads and writes the app sync data through Kong with the
signed-in user's token, so the same database rules apply as for the apps.
See the user documentation for
[accounts](https://arrgh106.github.io/Tivio/guides/accounts-and-profiles/),
[sources](https://arrgh106.github.io/Tivio/guides/sources/) and
[configuration](https://arrgh106.github.io/Tivio/reference/configuration/).

If you enable Studio, it runs in the same deployment. You can reach it through
an SSH tunnel to the localhost Kong port.

## Database

PostgreSQL stores accounts, profiles, add-ons, plugins, library items, watch
progress, settings, tracker connections, login sessions, and sync state.
Database access rules separate the data for each account. Tivio's own data
(sources, offers, assignments, add-on keys, admins, audit log) lives in the
schema `tivio`; source credentials are encrypted with `TIVIO_SECRET_KEY`.

`./tivio up` applies pending database updates automatically. You can also run
`./tivio migrate` after updating the installation. Each applied update is
recorded so it does not run twice.

## Storage

PostgreSQL stores file metadata, while the files themselves live in the
Docker volume `${TIVIO_VOLUME_PREFIX}_storage-data`. The `avatars` and
`covers` storage areas are created automatically. `./tivio up` and
`./tivio migrate` keep the built-in avatar catalog complete without replacing
uploaded files.

## Edge functions

Edge functions handle health checks, account deletion, TV sign-in, and tracker
sign-in. A function that needs administrative access first verifies either the
signed-in account or a one-time sign-in code.

## Network ports

| Port | Use |
| --- | --- |
| `80` and `443` | Caddy HTTP validation and HTTPS traffic |
| `8080` | External-proxy gateway on localhost (`TIVIO_PROXY_PORT`) |
| `3000` | Local Tivio web interface (`TIVIO_PORT`) |
| `8000` | Local Kong API and optional Studio |
| `5432` | Local PostgreSQL session pooling |
| `6543` | Local PostgreSQL transaction pooling |

The local Tivio, Kong, and database ports bind to the server's `127.0.0.1`
interface. Bundled Caddy publishes ports `80` and `443`. In external-proxy
mode, the gateway stays on localhost port `8080`, and the existing proxy
publishes HTTPS.
