---
title: Troubleshooting
description: Check the deployment with ./tivio doctor, read the logs, and fix the most common problems.
---

## Start with `./tivio doctor`

```sh
./tivio doctor
```

It checks each part of the deployment and prints one line per check:

```text
OK  Tivio
OK  Backend Discovery
OK  Auth
OK  Database and REST API
OK  Storage
OK  Edge Functions
OK  Public sign-up disabled
```

The sign-up check only runs on domain deployments. The first failing check
stops the run and points at the broken part. In
external-proxy mode, `./tivio up` checks the local gateway; run
`./tivio doctor` to test the public HTTPS route through your proxy.

## Status and logs

```sh
./tivio status          # all services and their health
./tivio logs tivio      # follow the Tivio service
./tivio logs caddy      # follow the gateway
./tivio logs            # follow everything
```

The containers are named `tivio-<service>-1`, for example `tivio-tivio-1`, so
`docker logs tivio-tivio-1` works as well.

For uptime monitors, use `/health` (answered by Caddy, always `200`) or
`/manage/healthz` (Tivio and its database). The domain root `/` answers with a
redirect to `/manage`.

## Common problems

### `./tivio pull` fails with `unauthorized` or `denied`

The image package on GHCR is not public, or you are not logged in. See
[Image from GHCR](/Tivio/operations/updating/#image-from-ghcr), or build the
image locally.

### Tivio does not start: `JWT_KEYS muss leer sein`

Tivio verifies tokens with `JWT_SECRET` (HS256) only and refuses to start when
`JWT_KEYS` is set to anything other than empty or `[]`. Empty `JWT_KEYS` in
`.env` and run `./tivio up`.

### Tivio does not start after changing `TIVIO_TIMEZONE`

An unknown zone name stops the start. Use an IANA name such as
`Europe/Berlin` or `America/New_York`.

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
- The app asks by IMDb id and the source only knows the TMDB id. Set
  `TMDB_API_KEY`.

### “Address not allowed” on a source

Only admin-owned sources may reach private (LAN) addresses. See
[Which addresses Tivio may reach](/Tivio/guides/sources/#which-addresses-tivio-may-reach).

### Everyone is locked out after a few failed sign-ins

`TIVIO_PROXY_HOPS` is too small for the number of proxies in front of Tivio,
so all clients share one address for the rate limit. See
[`TIVIO_PROXY_HOPS`](/Tivio/reference/configuration/#tivio_proxy_hops).

### `WARN DISABLE_SIGNUP is not true`

Anyone who can reach the domain could create an account. Set
`DISABLE_SIGNUP=true` in `.env` and run `./tivio up`.

### Setup says a port is busy

Bundled Caddy needs ports `80` and `443`. Setup names the process that uses
them. If it is your reverse proxy, use
[external-proxy mode](/Tivio/install/external-proxy/). In external mode, pick
another gateway port with `--proxy-port PORT`.

### An invitation link says “link invalid or expired”

Links work once and expire after 24 hours by default. Create a new one with
**Reset link** under **Administration → Accounts**.

## Report a bug

Open an issue on [GitHub](https://github.com/Arrgh106/Tivio/issues) with the
Tivio version, the installation type and the relevant log lines. Report
security problems privately, see [Security](/Tivio/reference/security/).
