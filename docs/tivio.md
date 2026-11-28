# Tivio: accounts and household media sources

Tivio is the web interface of this deployment. It replaces the Nuvio account
dashboard and adds household media sources: an instance admin manages the
accounts, account owners add their Jellyfin, Plex and Xtream servers, share
them with other accounts and assign them to profiles. The Nuvio apps receive
those sources through a managed Stremio add-on, so nothing is configured on
the devices.

Tivio is one Rust service (`services/tivio`, image `ghcr.io/arrgh106/tivio`)
in the Compose stack. Caddy sends `/manage`, `/addon` and every other path
that is not a backend API to it; the domain root `/` redirects to `/manage`.

| Path | Purpose |
| --- | --- |
| `/manage` | Web UI (sign in, overview, profiles, sources, offers, add-ons, plugins, library, collections, settings, devices, account, admin) |
| `/manage/healthz` | Health check (database reachable) |
| `/addon/<key>/manifest.json`, `/addon/<key>/stream/...` | Add-on for the Nuvio apps, one key per profile |

## Setup

`./nuvio setup` generates `TIVIO_SECRET_KEY` (encrypts stored source
credentials and the session cookie) and `TIVIO_DB_PASSWORD` (password of the
`tivio_app` database role). On installations from before Tivio, `./nuvio up`
adds both when they are missing and never changes existing values. Do not
change `TIVIO_SECRET_KEY` later: stored credentials could no longer be
decrypted.

`./nuvio up` starts the backend services first, applies the migrations (they
create the `tivio` schema and the `tivio_app` role), sets the role's password
from `.env` and only then starts Tivio. After updating the checkout, run
`./nuvio up` before other commands such as `./nuvio backup`.

Open the web UI:

- with a domain: `https://backend.example.com` (redirects to `/manage`)
- local mode: `http://localhost:3000` (`TIVIO_PORT`)

### First admin

Tivio has no sign-up page. Accounts come from GoTrue as before:

1. Create your own account once, for example by signing up in a Nuvio app
   against this backend or with `./nuvio import-account`.
2. Set `TIVIO_BOOTSTRAP_ADMIN_EMAIL=<that address>` in `.env` and run
   `./nuvio up`. At every start Tivio makes this account an instance admin if
   exactly one confirmed, not banned account has that address (the log says
   why otherwise).
3. Once you are admin, you may empty the variable again. Further admins and
   accounts are managed in the web UI. To stop public sign-ups through the
   API, set `DISABLE_SIGNUP=true` and run `./nuvio up`.

New accounts are created by the admin with an **invitation link**; a
forgotten password gets a **reset link** the same way. There is no e-mail:
the link is shown once, copy it and pass it on yourself.

- A link can be used once. Its first opening moves the token out of the
  address into a short-lived cookie.
- Reverse proxies (Caddy, an external proxy) may write the address of that
  first request, token included, to their access logs. Keep such logs
  private, or hand out links only shortly before they are used.

Passwords set in Tivio need at least 10 characters. New installations set
`PASSWORD_MIN_LENGTH=10` for GoTrue too; existing installations keep their
value (raise it in `.env` if the apps should enforce the same).

Changing the password in Tivio (Account page) signs out all other devices and
browsers of that account.

## Roles

| Role | Can |
| --- | --- |
| Instance admin | Create, lock and delete accounts, create invitation and reset links, manage the profiles and sources of every account, see all sources, offers and the audit log |
| Account owner | Manage their own profiles and sources, offer their own sources to other accounts, accept or decline offers, assign their own and accepted sources to their profiles |
| Profile (in the app) | Gets streams only from the sources assigned to it, through the add-on |

Admins do not see or change the Nuvio sync data (library, progress, add-ons,
settings) of other accounts.

## Sources

Supported types: **Jellyfin**, **Plex** and **Xtream** (VOD movies and
series). A source has a public address, which goes to the devices in stream
URLs, and optionally an internal address, which only the Tivio server uses for
its lookups (for example `http://192.168.1.20:8096`).

Each profile gets its own restricted access: a Jellyfin user, a Plex token of
a restricted user (Plex Home member or friend), or for Xtream the
source-wide login or one per profile. The source owner's admin credentials
never leave the server.

### Which addresses the server may reach (SSRF policy)

Tivio fetches data from the configured servers. So that an account cannot use
it to probe the internal network:

- Sources of **non-admin** accounts may only reach **public** addresses. This
  is checked after DNS resolution; private, loopback and link-local addresses
  are refused, redirects are not followed.
- Only **admins** can set an **internal address**, and only admin-owned
  sources may reach private addresses.

`TIVIO_ALLOW_PRIVATE_SOURCES=true` lifts this restriction for all accounts.
It exists **for tests and local development only** and is dangerous on a
real instance: every account could then make the server send requests into
your network. It is not part of `.env.example` or `compose.yml`.

## Offers

An owner can offer a source to another account. The offer carries **one**
restricted access (for example a Plex friend with selected libraries, or a
Jellyfin user for that account); all profiles of the recipient use it. The
recipient decides which of their profiles get the source, but never sees the
credentials or the server address in the web UI and cannot pass the source
on. Withdrawing the offer or deleting the source removes it from all of the
recipient's profiles immediately.

### Privacy limit of direct play

Streams go **directly** from the media server to the device; Tivio does not
proxy them. The devices of a profile therefore necessarily receive the
server's public address and the profile's (or offer's) restricted token in
the stream URLs, and someone with access to such a device can read them.
Tivio guarantees that a device only ever receives the access of its own
profile or offer, never the owner's credentials or another profile's access.
Only offer sources to accounts you trust with that restricted access.

## The add-on

Every profile with at least one assigned source gets a managed add-on entry
(`https://<domain>/addon/<key>/manifest.json`) in its Nuvio add-on list. The
apps may reorder or disable it, but sync does not delete it. The key in the
URL is the only authentication, so treat the add-on URL like a password.
Without `TMDB_API_KEY`, titles the apps request by IMDb id can only be found
in sources that know that IMDb id themselves; with it, Tivio maps IMDb ids to
TMDB ids.

## Configuration

All variables are in `.env`; `compose.yml` passes them to the service.

| Variable | Default | Meaning |
| --- | --- | --- |
| `TIVIO_SECRET_KEY` | generated | 64 hex characters, AES-256-GCM key; never change |
| `TIVIO_DB_PASSWORD` | generated | Password of the `tivio_app` role, set by `./nuvio configure` |
| `TIVIO_BOOTSTRAP_ADMIN_EMAIL` | empty | Account that becomes admin at startup |
| `TMDB_API_KEY` | empty | TMDB v3 API key (IMDb to TMDB id mapping), optional |
| `TIVIO_PROXY_HOPS` | `1` | Reverse proxies in front of Tivio, see below |
| `TIVIO_TIMEZONE` | `Europe/Berlin` | IANA zone for all times shown and entered in the UI |
| `TIVIO_PORT` | `3000` | Local mode only: loopback port of the web UI |
| `TIVIO_IMAGE` | `ghcr.io/arrgh106/tivio:latest` | Image to run, for example a local build |

### `TIVIO_PROXY_HOPS`

Tivio limits failed sign-ins and invitation attempts per client IP. Behind
reverse proxies it reads the client IP from `X-Forwarded-For`, where every
proxy appends the address it received the request from; the value says how
many proxies sit in front of Tivio, Caddy included:

- bundled Caddy: `1` (`./nuvio setup --domain ...` writes it)
- external proxy (Nginx, Traefik, Nginx Proxy Manager ...) in front of Caddy:
  `2` (`--proxy external` writes it)
- local mode: always `0`, there is no proxy (`compose.local.yml`)

If more proxies are chained (for example a CDN or a second Nginx), add one per
proxy, run `./nuvio up`, and make sure each of them appends to
`X-Forwarded-For`. A value that is too small makes all clients share the
address of one proxy (one client's failed attempts lock out everyone); a value
that is too large lets clients forge their address. `./nuvio set-domain`
rewrites the value for the chosen mode.

### `TIVIO_TIMEZONE`

Times are stored and sent as UTC and shown in this zone. The time zone rules
are compiled into the binary; when the rules of your zone change, pull a newer
image (`./nuvio pull`, `./nuvio up`) or rebuild it. An unknown name stops the
start with an error.

## Backup and restore

`./nuvio backup` includes the `tivio` schema (sources, offers, assignments,
add-on keys, admins, audit log). Source credentials stay encrypted in the
dump; restoring them needs the same `TIVIO_SECRET_KEY`, so back up `.env`
separately and safely. `./nuvio restore` replaces the `tivio` tables like the
others; a backup from before Tivio restores with empty Tivio tables.

## Building the image

```sh
docker build -t tivio:dev services/tivio
echo TIVIO_IMAGE=tivio:dev >> .env
./nuvio up
```

The image is built from the committed `assets/app.css`; no Node or Tailwind
is needed. `.github/workflows/publish-tivio.yml` tests the service and
publishes `linux/amd64` and `linux/arm64` images on every push to `main` that
touches `services/tivio`. The container runs as a non-root user without a
shell; its health check is `/tivio healthcheck`.
