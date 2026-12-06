# How the deployment works

Developer notes on the Tivio deployment. The user documentation lives on the
website: [arrgh106.github.io/Tivio](https://arrgh106.github.io/Tivio/)
([Architecture](https://arrgh106.github.io/Tivio/reference/architecture/),
German: [Architektur](https://arrgh106.github.io/Tivio/de/reference/architecture/)).
How the image is built and how it works inside is in
[aio/README.md](../aio/README.md).

Tivio runs as one container: the image `ghcr.io/arrgh106/tivio`, container
name `tivio`. s6 starts every service as a process in it; all of them listen
on loopback, only Caddy on port 80 (and 443 in HTTPS mode) is reachable from
outside. The diagram shows how requests move through the services.

```text
HTTPS browser/client --> existing reverse proxy (or Caddy itself in HTTPS mode)
                          +-- Caddy (edge, container port 80/443)
                                +-- /, /manage, /addon --> Tivio (web UI + add-on)
                                +-- API routes --> API gateway (Caddy, service gateway)
                                                     +-- Auth
                                                     +-- PostgREST --> PostgreSQL
                                                     +-- Storage ---> PostgreSQL + /config/storage
                                                     +-- Edge Runtime --> Edge Functions

docker exec tivio tivio ...
    +-- doctor, credentials
    +-- backup and restore ----> PostgreSQL + /config/storage
    +-- import-account --------> API gateway
start of the container
    +-- migrations, tivio_app password, instance settings --> PostgreSQL
```

## Names

| What | Name |
| --- | --- |
| Image and container | `ghcr.io/arrgh106/tivio`, container `tivio` |
| Operator tool | `docker exec tivio tivio <command>` |
| Settings | `aio/defaults.env` (the documented keys), container variables, `/config/overrides.env` |
| Secrets | `/config/secrets.env` |
| Backup folders | `/config/backups/tivio-<time>-<id>` |
| Unraid template | `unraid/tivio-aio.xml` |
| Internal database schemas | `tivio`, `tivio_private` (instance settings), `tivio_migrations` (applied migrations) |
| Health check `/health` | `{"service":"tivio-backend","status":"ok"}` |
| Storage bucket and tenant | `tivio` (`GLOBAL_S3_BUCKET`, `STORAGE_TENANT_ID`) |

Names the apps rely on keep their upstream spelling: the tables, views and
functions in the `public` schema that the apps reach through PostgREST, the Edge
Function paths and storage buckets, and stored app values such as `NUVIO` and
`NUVIO_SYNC`. Since the clear cut (migration 37,
`docs/superpowers/specs/2026-12-06-tivio-cut-design.md`) the app-facing names
are Tivio's: the discovery endpoint `/.well-known/tivio` with its
`"service":"tivio"` answer, the client names (`Tivio TV`, `Tivio Mobile`,
`Tivio Web`, `Tivio Desktop`), session ids `tivio-session-…` and the account
backup format `tivio_account_backup` (the restore also takes Nuvio's
`nuvio_account_backup`). `/.well-known/nuvio` is gone (404).

## Request flow

The Tivio apps use one backend URL for sign-in, synchronization, file storage,
and supporting functions. They fetch public connection settings
from `/.well-known/tivio`. The request does not require authentication.

A browser that opens the public backend URL is redirected to the Tivio web
interface under `/manage`; `/addon` serves Tivio's add-on to the apps.
Supabase API paths go to the API gateway (Caddy, service `gateway`,
`aio/gateway/Caddyfile`) instead. In proxy mode (`TIVIO_PROXY_MODE=external`,
the default) the server's existing proxy terminates HTTPS and sends all
traffic to the container's port 80. In HTTPS mode (`bundled`) the container's
Caddy terminates HTTPS itself.

Tivio is one Rust service (`services/tivio`) that connects to PostgreSQL as
its own `tivio_app` role (schema `tivio`, not published through PostgREST),
uses GoTrue for sign-in and account administration, and reads and writes the
app sync data through the API gateway with the signed-in user's token, so the
same database rules apply as for the apps. See the user documentation for
[accounts](https://arrgh106.github.io/Tivio/guides/accounts-and-profiles/),
[sources](https://arrgh106.github.io/Tivio/guides/sources/) and
[configuration](https://arrgh106.github.io/Tivio/reference/configuration/).

## Database

PostgreSQL stores accounts, profiles, add-ons, library items, watch progress,
settings, tracker connections, login sessions, and sync state.
Database access rules separate the data for each account. Tivio's own data
(sources, accesses, grants, assignments, add-on keys, admins, audit log) lives
in the schema `tivio`; source credentials are encrypted with
`TIVIO_SECRET_KEY`.

On every start the container's `migrate` step applies the pending migrations
of `database/migrations`. Each applied migration is recorded in
`tivio_migrations.schema_migrations`, so it does not run twice.

## Storage

PostgreSQL stores file metadata, while the files themselves live in
`/config/storage`. The `avatars` and `covers` storage areas are created
automatically. On every start the `seed-avatars` step keeps the built-in
avatar catalog complete without replacing uploaded files.

## Edge functions

Edge functions (`aio/functions`) handle health checks, account deletion,
TV sign-in, and tracker sign-in. A function that needs administrative access
first verifies either the signed-in account or a one-time sign-in code.

## Network ports

| Port | Use |
| --- | --- |
| `80` | Proxy mode: plain HTTP for the reverse proxy (published on a host port, for example 8080). HTTPS mode: HTTP validation and redirect. |
| `443` | HTTPS mode only |

Every other service listens on loopback inside the container. Developer mode
(`aio/dev/run.sh`, see [CONTRIBUTING.md](../CONTRIBUTING.md)) publishes the
web UI on `127.0.0.1` only.
