---
title: Troubleshooting
description: Check the installation with tivio doctor, read the log, and fix the most common problems.
---

## Start with `tivio doctor`

```sh
docker exec tivio tivio doctor
```

It checks the services inside the container and then each part of the
backend, one line per check:

```text
OK  Services running (s6)
OK  Tivio
OK  Backend Discovery
OK  Auth
OK  Database and REST API
OK  Storage
OK  Edge Functions
OK  Proxy upstream (container port 80)
OK  Database extensions (at the versions of this image)
OK  Public sign-up disabled
```

The first failing check stops the run and points at the broken part.
`doctor` tests through the container's own port by default; add `--public`
to test the public HTTPS route through your reverse proxy as well.

`Database extensions` fails when an extension of the database is not at the
version of the image. Every start updates them, so restart the container
(`docker restart tivio`). If the check still fails, the log names the
extension that could not be updated (a line with `extension` and
`WARNING`). `tivio backup` and `tivio restore` only warn about it: their
result does not depend on it.

## The log

```sh
docker logs tivio            # everything since the start
docker logs -f tivio         # follow
```

All services of the container write to this one log; the lines of the start
script begin with `tivio-aio:`. On Unraid, the log icon on the Docker page
shows the same.

For uptime monitors, use `/health` (answered by Caddy, always `200`) or
`/manage/healthz` (Tivio and its database). The domain root `/` answers with a
redirect to `/manage`.

## Common problems

### The container stops right after the start

Read the last lines of `docker logs tivio`: the start script names the
problem and, where there is one, the fix. The most common ones:

- `set TIVIO_DOMAIN (host name of the reverse proxy) or TIVIO_PUBLIC_URL`:
  the container has no public address yet.
- A file or folder in `/config` with the wrong owner, often after copying
  `/config` or creating a file as root. See
  [Owners in `/config`](/Tivio/install/all-in-one/#owners-in-config).
- A container variable with a secret that differs from
  `/config/secrets.env`: once the file exists, it is authoritative. Remove
  the variable.

### Tivio does not start: `JWT_KEYS muss leer sein`

Tivio verifies tokens with `JWT_SECRET` (HS256) only and refuses to start when
`JWT_KEYS` is set to anything other than empty or `[]`. Remove `JWT_KEYS`
from the container variables and `/config/overrides.env`.

### Tivio does not start after changing `TIVIO_TIMEZONE`

An unknown zone name stops the start. Use an IANA name such as
`Europe/Berlin` or `America/New_York` (in `TIVIO_TIMEZONE` or `TZ`).

### QR sign-in on the TV fails: “Anonymous sign-ins are disabled”

This is expected with `ENABLE_ANONYMOUS_USERS=false`. Use the E-Mail tab. See
[Connect the apps](/Tivio/guides/connect-apps/#sign-in-with-e-mail-and-password).

### A profile shows no Tivio streams

- The profile has no source assigned, or its access is missing
  (“Assigned · no access, no streams”).
- The profile uses the add-ons of profile 1 in the app. The overview shows a
  warning. Turn on separate add-ons for the profile in the app.
- The title is new. Jellyfin and Plex titles appear after at most 15 minutes,
  Xtream titles after at most 6 hours.
- The app asks by IMDb id and the source only knows the TMDB id. Enter a
  TMDB key as Root under **Administration → Integrations** (or set
  `TMDB_API_KEY` as fallback).

### “Address not allowed” on a source

Only Root sources may reach private (LAN) addresses. A home server belongs
under **Administration → All sources → New source**. See
[Which addresses Tivio may reach](/Tivio/guides/sources/#which-addresses-tivio-may-reach).

### Everyone is locked out after a few failed sign-ins

`TIVIO_PROXY_HOPS` is too small for the number of proxies in front of Tivio,
so all clients share one address for the rate limit. See
[`TIVIO_PROXY_HOPS`](/Tivio/reference/configuration/#tivio_proxy_hops).

### `WARN DISABLE_SIGNUP is not true`

Anyone who can reach the domain could create an account. Remove the variable
`DISABLE_SIGNUP` (the default is `true`) or set it to `true`, and recreate the
container.

### Sign-in fails: “This request did not come from this page”

(German interface: “Die Anfrage kam nicht von dieser Seite”.) The web UI was
opened through another address than Tivio's public one, usually
`http://<host IP>:<port>/manage`. Tivio accepts the sign-in form (and the
forms for setting a password from an invitation, changing your password and
deleting your account) only from its public address (`TIVIO_PUBLIC_URL`,
derived from `TIVIO_DOMAIN`) and refuses them from any other origin. Open the web UI at the public HTTPS address, for
example `https://tivio.example.com/manage`; `docker exec tivio tivio
credentials` prints it. The host port is only for the reverse proxy. On
Unraid, set the container's **WebUI** link to that address, see
[Unraid](/Tivio/install/unraid/#open-the-web-ui-through-your-domain). If the
error also appears at the public address, `TIVIO_DOMAIN` or `TIVIO_PUBLIC_URL`
does not match the address in the browser (another host name, `http` instead
of `https`, or a port).

### The port is already in use

The host port of the container (for example `8080`) is taken by another
program. Publish another host port (`-p 8088:80`, or the **Web port** in the
Unraid template) and point the reverse proxy at it. HTTPS mode needs ports
`80` and `443`; if your reverse proxy holds them, use the default proxy mode,
see [Behind an existing reverse proxy](/Tivio/install/external-proxy/).

### Where is the setup code?

The web UI shows the setup page until the Root account exists. The code is
in the container log, in the line with `TIVIO EINRICHTUNGSCODE` (Unraid: the
log icon of the container), or:

```sh
docker exec tivio tivio setup-code
```

Each start without Root makes a new code, so take the newest line. Too many
wrong codes from one address are rate limited for a few minutes. See
[First setup](/Tivio/guides/administration/#first-setup).

### Root password forgotten

```sh
docker exec -it tivio tivio root-password
```

sets a new one and signs Root out everywhere, see
[Reset the Root password](/Tivio/guides/administration/#reset-the-root-password).

### The former admin account has no administration any more

Since the Root account, no ordinary account has administration rights. Set
up Root (the web UI shows the setup page after the update) and sign in with
its user name. See
[Upgrading from an older version](/Tivio/guides/administration/#upgrading-from-an-older-version).

### An invitation link says “link invalid or expired”

Links work once and expire after 24 hours by default. Create a new one with
**Reset link** under **Administration → Accounts**.

## Report a bug

Open an issue on [GitHub](https://github.com/Arrgh106/Tivio/issues) with the
Tivio version (the image tag), the host (Unraid or another Docker host) and the
relevant log lines. Report security problems privately, see
[Security](/Tivio/reference/security/).
