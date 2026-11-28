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

The domain root now answers `303 See Other` instead of a page. Uptime
monitors should check `/health` (Caddy, always `200` with a small JSON body)
or `/manage/healthz` (Tivio and its database) instead of `/`.

| Path | Purpose |
| --- | --- |
| `/manage` | Web UI (sign in, overview, profiles, sources, offers, add-ons, plugins, library, collections, settings, devices, account, admin) |
| `/manage/healthz` | Health check (database reachable) |
| `/addon/<key>/manifest.json`, `/addon/<key>/stream/...` | Add-on for the Nuvio apps, one key per profile |

## Setup

`./nuvio setup` generates `TIVIO_SECRET_KEY` (encrypts stored source
credentials and the session cookie) and `TIVIO_DB_PASSWORD` (password of the
`tivio_app` database role). On installations from before Tivio, `./nuvio up`
adds both when they are missing and never changes existing values (as do
`./nuvio configure`, `migrate`, `backup` and `restore`). Do not
change `TIVIO_SECRET_KEY` later: stored credentials could no longer be
decrypted.

`./nuvio up` starts the backend services first, applies the migrations (they
create the `tivio` schema and the `tivio_app` role), sets the role's password
from `.env` and only then starts Tivio. After updating the checkout, run
`./nuvio up` before other commands such as `./nuvio backup`.
Take the backup *before* updating the checkout: `./nuvio backup` restarts
the stack from the current compose files, and on a checkout that is newer than
the running stack it would start Tivio before its migrations have run.

Upgrading an installation that still has the Nuvio account dashboard: update
the checkout and run `./nuvio up`. It removes the old `account-dashboard`
container (`--remove-orphans`; services of disabled profiles such as Studio
are kept) and recreates Caddy with the new routes.

Open the web UI:

- with a domain: `https://backend.example.com` (redirects to `/manage`)
- local mode: `http://localhost:3000` (`TIVIO_PORT`)

### Public sign-up

GoTrue's public sign-up API lets anyone who reaches the backend create an
account. Tivio has no sign-up page; on a deployment with a public domain,
**turning public sign-up off is a required step**:

```sh
DISABLE_SIGNUP=true
ENABLE_ANONYMOUS_USERS=false
```

New installations (`./nuvio setup`) write both values. Existing installations
keep their `.env` (nothing is changed automatically); set the values yourself
and run `./nuvio up`. `./nuvio doctor` warns on a domain deployment when
`DISABLE_SIGNUP` is not `true`. `ENABLE_EMAIL_SIGNUP` stays `true`: it also
switches e-mail/password sign-in on.

Anonymous sign-ins: the Nuvio Smart TV web app (webOS/Tizen) starts its QR
sign-in with an anonymous GoTrue session. With the values above that QR
sign-in fails there; sign in with e-mail and password on those TVs instead
(the Android TV app starts its QR sign-in with the publishable key only). GoTrue
refuses anonymous sign-ins whenever `DISABLE_SIGNUP=true`, so enabling them
needs `DISABLE_SIGNUP=false` plus `ENABLE_ANONYMOUS_USERS=true`, which opens
public sign-up again. Do that only on a deployment that is not reachable from
the internet.

### First admin

Accounts come from GoTrue as before:

1. Create your own account once. With public sign-up off, either import it
   with `./nuvio import-account` (it creates the local account through the
   admin API), or set `DISABLE_SIGNUP=false`, run `./nuvio up`, sign up in a
   Nuvio app against this backend, then set `DISABLE_SIGNUP=true` again and
   run `./nuvio up`.
2. Set `TIVIO_BOOTSTRAP_ADMIN_EMAIL=<that address>` in `.env` and run
   `./nuvio up`. At every start Tivio makes this account an instance admin if
   exactly one confirmed, not banned account has that address (the log says
   why otherwise).
3. Once you are admin, you may empty the variable again. Further admins and
   accounts are managed in the web UI (invitations work with public sign-up
   off).

New accounts are created by the admin with an **invitation link**; a
forgotten password gets a **reset link** the same way. There is no e-mail:
the link is shown once, copy it and pass it on yourself.

- A link can be used once. Its first opening moves the token out of the
  address into a short-lived cookie (15 minutes).
- A link is valid for GoTrue's `MAILER_OTP_EXP`, by default 86400 seconds
  (24 hours), counted from its creation. `compose.yml` does not pass this
  variable to GoTrue, so the default applies; to change it, add
  `GOTRUE_MAILER_OTP_EXP: <seconds>` to the `auth` service's `environment` in
  a Compose override file and run `./nuvio up`. An expired link shows "link
  invalid or expired"; create a new one.
- Reverse proxies (Caddy, an external proxy) may write the address of that
  first request, token included, to their access logs. Keep such logs
  private, or hand out links only shortly before they are used.

Passwords set in Tivio need at least 10 characters. New installations set
`PASSWORD_MIN_LENGTH=10` for GoTrue too; existing installations keep their
value (raise it in `.env` if the apps should enforce the same).

Changing the password in Tivio (Account page) signs out all other devices and
browsers of that account.

GoTrue's own recovery and redirect addresses (`SITE_URL`,
`ADDITIONAL_REDIRECT_URLS`) stay at the domain root and are not changed for
Tivio. The deployment sends no e-mail (no SMTP), so GoTrue's mail links are
not used; invitation and reset links are generated by Tivio itself and point
to `/manage/einladung`.

## Roles

| Role | Can |
| --- | --- |
| Instance admin | Create, lock and delete accounts, create invitation and reset links, make other accounts admins and revoke that, manage the profiles of every account, list all sources (name, type, owner and counts, no addresses or credentials) and read the audit log; plus everything an account owner can do with their own account |
| Account owner | Manage their own profiles and sources, offer their own sources to other accounts, accept or decline offers, assign their own and accepted sources to their profiles |
| Profile (in the app) | Gets streams only from the sources assigned to it, through the add-on |

Admins cannot edit the sources of other accounts, assign other accounts'
sources, or accept or decline offers on another account's behalf (not part of
v1). They do not see or change the Nuvio sync data (library, progress,
add-ons, settings) of other accounts.

### Changes made outside Tivio

- `./nuvio import-account` into an account that already has Tivio
  assignments removes them: Nuvio's restore deletes and recreates the
  account's profiles and add-ons, and deleting a profile also deletes its
  Tivio assignments and add-on key. Assign the sources again afterwards.
- Deleting an account from inside a Nuvio app bypasses Tivio: it does not
  check that at least one admin remains, and the recipients of that
  account's offers are not resynchronised. The leftover rows are stale but
  harmless (they no longer lead to a stream). If the last admin deleted their
  own account that way, make another account admin with
  `TIVIO_BOOTSTRAP_ADMIN_EMAIL` (see "First admin").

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

Assigning a source switches profiles 2 to 6 to their own add-on list. If the
app later switches such a profile back to "use the add-ons of profile 1", it
no longer sees its Tivio add-on; the overview and the profile page then show
a warning for that profile.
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

Tivio verifies access tokens with `JWT_SECRET` (HS256) only. It refuses to
start ("Tivio unterstützt nur HS256 (JWT_SECRET); JWT_KEYS muss leer sein")
when `JWT_KEYS` is set to anything other than empty or `[]`; keep GoTrue on
the shared secret.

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

`ghcr.io/arrgh106/tivio` is built and published by
`.github/workflows/publish-tivio.yml` (tests first, then `linux/amd64` and
`linux/arm64`) on every push to `main` that touches `services/tivio`.

A package published to GHCR for the first time is **private**. Until it is
public, `docker compose pull` on the server fails with `unauthorized` or
`denied`. Either make it public (GitHub, Packages, `tivio`, Package
settings, Change visibility) or log in on the server with a token that may
read packages:

```sh
docker login ghcr.io -u <github-user>   # password: a token with read:packages
```

Or build the image locally on the server and use it instead:

```sh
docker build -t tivio:local services/tivio
```

Then set `TIVIO_IMAGE=tivio:local` in `.env` and run `./nuvio up`. Rebuild
after every update of the checkout (`git pull`, `docker build ...`,
`./nuvio up`), because `./nuvio pull` cannot fetch a local tag. The build needs
no Node or Tailwind (the committed `assets/app.css` is used); a first build
takes a few minutes.

The container runs as a non-root user without a shell; its health check is
`/tivio healthcheck`.
