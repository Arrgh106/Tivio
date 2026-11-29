---
title: Configuration
description: The TIVIO_* settings in .env and the other settings that matter for Tivio.
---

All settings live in `.env` in the checkout. `./tivio setup` creates it from
`.env.example` and generates the secrets. After a change, run `./tivio up`.
Never commit `.env`.

In the [All-in-One container](/Tivio/install/all-in-one/) the same settings are
container variables (for example `TIVIO_DOMAIN`, `TIVIO_PROXY_MODE`,
`TIVIO_PUBLIC_URL`, `TIVIO_BOOTSTRAP_ADMIN_EMAIL`, `TMDB_API_KEY`, `TZ` as the
time zone) or lines in `/config/overrides.env`. The Compose-only entries
below (`COMPOSE_FILE`, ports, `TIVIO_PROXY_NETWORK`, `*_IMAGE`) do not apply
there. In proxy mode `TIVIO_PROXY_HOPS` is `2`, in HTTPS mode `1`, set
automatically.

## Deployment

| Variable | Default | Meaning |
| --- | --- | --- |
| `TIVIO_PROXY_MODE` | `local` | `local`, `bundled` or `external`. Written by `setup` and `set-domain`. |
| `TIVIO_DOMAIN` | `localhost` | Public hostname. Written by `setup --domain` and `set-domain`. |
| `TIVIO_PROXY_PORT` | `8080` | External-proxy mode: loopback port of the HTTP gateway (`--proxy-port`). |
| `TIVIO_PROXY_NETWORK` | `tivio-proxy` | External-proxy mode: Docker network shared with a proxy in Docker. Letters, digits, `_`, `.` and `-` only. |
| `TIVIO_PROXY_HOPS` | `1` | Reverse proxies in front of Tivio, see [below](#tivio_proxy_hops). |
| `TIVIO_PORT` | `3000` | Local mode only: loopback port of the web UI. |
| `TIVIO_IMAGE` | from `versions.env` (`tivio:local`) | Image of the Tivio service, a local build of `services/tivio` (Tivio is published only as the All-in-One image). All image versions are pinned in `versions.env`; a `*_IMAGE` line in `.env` overrides one. |
| `COMPOSE_FILE` | `compose.yml:compose.local.yml` | Compose files of the deployment mode. Written by `setup` and `set-domain`. |

## Tivio service

| Variable | Default | Meaning |
| --- | --- | --- |
| `TIVIO_SECRET_KEY` | generated | 64 hex characters, AES-256-GCM key for stored source credentials and the session cookie. **Never change it.** With a different key the encrypted data in the database and in backups can no longer be read. |
| `TIVIO_DB_PASSWORD` | generated | Password of the `tivio_app` database role. Set by `./tivio configure` (and `./tivio up`). |
| `TIVIO_BOOTSTRAP_ADMIN_EMAIL` | empty | Existing account that becomes an admin at startup. It must be confirmed and not banned. Empty it once an admin exists. |
| `TIVIO_TIMEZONE` | `Europe/Berlin` | IANA zone in which the web UI shows and accepts all times. Stored and sent as UTC. An unknown name stops the start. |
| `TMDB_API_KEY` | empty | TMDB v3 API key. Maps the IMDb ids the apps send to TMDB ids when looking up titles. Optional. |

`./tivio up` generates `TIVIO_SECRET_KEY` and `TIVIO_DB_PASSWORD` when they are
missing and never changes existing values.

`TIVIO_ALLOW_PRIVATE_SOURCES=true` (default `false`) lets the sources of every
account reach private addresses, so any account could make your server send
requests into your local network. It is not an `.env` setting: `compose.yml`
does not pass it to the container on purpose, and a line in `.env` has no
effect. It can only be set with a Compose override file. See
[Lifting the restriction for all accounts](/Tivio/guides/sources/#lifting-the-restriction-for-all-accounts).
Admin-owned sources may use LAN addresses without it.

### `TIVIO_PROXY_HOPS`

Tivio limits failed sign-ins and invitation attempts per client IP. Behind
reverse proxies it reads the client IP from `X-Forwarded-For`, where every
proxy appends the address it received the request from. The value says how
many proxies sit in front of Tivio, Caddy included:

- bundled Caddy: `1` (written by `./tivio setup --domain …`)
- external proxy in front of Caddy (Nginx Proxy Manager, Traefik, Nginx …):
  `2` (written by `--proxy external`)
- local mode: always `0`, there is no proxy (`compose.local.yml`)

If more proxies are chained, for example a CDN, add one per proxy, run
`./tivio up`, and make sure each of them appends to `X-Forwarded-For`. A value
that is too small makes all clients share the address of one proxy, so one
client's failed attempts lock out everyone. A value that is too large lets
clients forge their address. `./tivio set-domain` rewrites the value for the
chosen mode.

## Nuvio Cloud import

| Variable | Default | Meaning |
| --- | --- | --- |
| `TIVIO_CLOUD_URL` | `https://api.nuvio.tv` | Official Nuvio Cloud, the source of `./tivio import-account`. |
| `TIVIO_CLOUD_PUBLISHABLE_KEY` | public key | The cloud's publishable key. Public client configuration, not a secret. |
| `IMPORT_ACCOUNT_AFTER_UP` | `false` | Run the importer after the next `./tivio up` (`setup --import-account`). |

## Sign-up and auth

| Variable | Default | Meaning |
| --- | --- | --- |
| `DISABLE_SIGNUP` | `true` | Turns GoTrue's public sign-up off. Required on a public domain. Also blocks anonymous sign-ins. |
| `ENABLE_ANONYMOUS_USERS` | `false` | Anonymous sign-ins, needed by the QR sign-in of the TV app. See [Connect the apps](/Tivio/guides/connect-apps/#sign-in-with-e-mail-and-password). |
| `ENABLE_EMAIL_SIGNUP` | `true` | Keep `true`: it also switches e-mail and password sign-in on. |
| `ENABLE_EMAIL_AUTOCONFIRM` | `true` | Confirms new e-mail addresses automatically until SMTP is configured. |
| `PASSWORD_MIN_LENGTH` | `10` | GoTrue's minimum password length. Passwords set in Tivio always need 10. |
| `JWT_KEYS` | empty | Keep empty. Tivio verifies tokens with `JWT_SECRET` (HS256) only and refuses to start otherwise. |
| `SMTP_*` | dummy values | Mail server for GoTrue's own mails. Set it and `ENABLE_EMAIL_AUTOCONFIRM=false` to send verification and recovery mails. |

## Other settings

| Variable | Meaning |
| --- | --- |
| `DEFAULT_CATALOG_URL` | Default catalog of the deployment (`setup --catalog-url`). |
| `SUPABASE_PUBLIC_URL`, `API_EXTERNAL_URL`, `SITE_URL` | Public URLs, written by `setup` and `set-domain`. |
| `POSTGRES_PASSWORD`, `JWT_SECRET`, `ANON_KEY`, `SERVICE_ROLE_KEY`, … | Generated by `setup`. `ANON_KEY` is the publishable key for the apps. Keep all others on the server. |

The remaining settings in `.env.example` configure the Supabase services and
rarely need a change.
