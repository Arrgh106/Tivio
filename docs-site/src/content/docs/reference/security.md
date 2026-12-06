---
title: Security
description: How to report a vulnerability, the deployment checklist and the security model of Tivio.
---

## Report a vulnerability

[Report a vulnerability privately through GitHub Security Advisories](https://github.com/Arrgh106/Tivio/security/advisories/new).
Include the affected version, reproduction steps and the possible impact.
Please do not open a public issue for security problems.

## Deployment checklist

- Let the container generate its secrets on the first start; never put
  secrets into a template, a file in Git or a screenshot.
- Keep `/config` on a local disk or cache path, and keep a copy of
  `/config/secrets.env` apart from the backups.
- Let your reverse proxy terminate HTTPS and renew the certificate, or use
  [HTTPS mode](/Tivio/install/all-in-one/#https-mode).
- Never forward the container's HTTP port to the internet. Only the reverse
  proxy should reach it: publish it on loopback, use a shared Docker network,
  or at least close it to guests and untrusted devices on the LAN.
- Avoid host networking: it puts the internal service ports (`5432`, `3000`,
  `9999` and others) on the host's loopback interface.
- Use the publishable key shown by `docker exec tivio tivio credentials` in
  the apps. Keep `SERVICE_ROLE_KEY` and the database passwords on the server.
- Keep public sign-up off on a public domain (`DISABLE_SIGNUP=true`, the
  default). `tivio doctor` warns otherwise.
- Run `docker exec tivio tivio doctor` after installation, configuration
  changes and updates.
- Create and verify a backup before updating. Store backups securely: they
  contain account records and Storage files.
- Keep the automatic safety backup until a restore has been verified, and
  only restore backups you trust.
- Keep the host operating system and Docker Engine updated.

## The container

All services of the container listen on loopback inside the container; only
its Caddy is reachable from outside, on port `80` (and `443` in HTTPS mode).
Each service runs as its own non-root user. Postgres is never published.
Each service also signs in to the database with its own role and password;
only the database service knows the administrators' password
(`POSTGRES_PASSWORD`).

- **Client addresses.** In proxy mode Tivio trusts `X-Forwarded-For` over two
  hops, your proxy and its own Caddy. A client that reaches the container's
  port directly could forge its address and dodge the rate limits.
- **`/config` is untrusted input.** Its owner (`PUID`) is not root inside the
  container. The start script opens the files there without following links,
  reads only the documented settings from them and refuses files and folders
  with an unexpected owner, see
  [Owners in `/config`](/Tivio/install/all-in-one/#owners-in-config).
- **Backups** are checked completely before anything is changed: checksums,
  version, key fingerprint and the contents of the Storage archive. The
  fingerprint is a compatibility check, not authentication: a restore runs as
  the database superuser.

## Secrets

The container generates fresh secrets on the first start and stores them in
`/config/secrets.env`, readable only by `PUID`. The service-role key and the
database credentials grant administrative access to all account data.

`TIVIO_SECRET_KEY` encrypts the stored source credentials and the session
cookie. Back it up together with `secrets.env`, and never change it: with a
different key the encrypted data in the database and in backups can no longer
be read.

## The Tivio service

Tivio runs as its own non-root user and is reached only through the
container's Caddy.

- **Root.** The one administration account is not an app account: it has
  no GoTrue identity, so it cannot sign in to the apps, and no account has
  administration rights. It is created once with a setup code that only the
  container log and `docker exec tivio tivio setup-code` show (only until
  Root exists, never in a backup), and its password is reset only with
  `docker exec -it tivio tivio root-password`, which ends every Root
  session. Its password is stored as an Argon2id hash. Use a long random
  password.
- **Sign-in limits.** Failed sign-ins and invitation attempts are limited per
  e-mail address and per client IP. Root sign-ins and setup codes are
  limited per client IP, so strangers cannot lock Root out. The client IP comes from
  `X-Forwarded-For`, so [`TIVIO_PROXY_HOPS`](/Tivio/reference/configuration/#tivio_proxy_hops)
  must match the number of proxies.
- **Invitation and reset links** work once and expire. Proxies may log them;
  keep access logs private.
- **Source credentials** are encrypted with AES-256-GCM, bound to their row.
  Nobody can read them back in the web UI, not even Root; they can only
  be replaced. The Jellyfin admin API key of a source never leaves the
  server, and Jellyfin passwords are not stored at all.
- **Accounts stay apart.** No account sees another account's name, e-mail or
  existence. The owner of a source sees per access only whether it is free,
  theirs or granted to someone else; a recipient sees the source's name and
  type, never its address, owner or credentials.
- **Profiles are ticked explicitly.** No source reaches a profile unless its
  owner or Root chose it for that profile.
- **Network access.** Sources of accounts may only reach public addresses,
  checked after DNS resolution, without following redirects, also after
  Root accepted them or created them for the account. Only Root sources may
  reach private addresses. See
  [Sources](/Tivio/guides/sources/#which-addresses-tivio-may-reach).

## The add-on and direct play

The key in an add-on URL (`/addon/<key>/manifest.json`) is the only
authentication of the add-on. Treat it like a password.

Streams go directly from the media server to the device, so the devices of a
profile receive the server's public address and the token or login of the
access assigned to it. Tivio makes sure that a device only gets the access
assigned to its own profile, never the owner's admin key or another account's
access. Use restricted users for every access, and only grant accesses to
accounts you trust with them.

Devices of home network accounts get the home network address instead while
they are at home: the add-on lists a sealed play link on Tivio, bound to the
add-on key and valid for 30 days, and Tivio answers it with a redirect (302)
to the home network or the public address, checking account, assignment and
access again on every play. See
[Home network playback](/Tivio/guides/home-network/).

## E-mail authentication

By default, the backend confirms new e-mail addresses automatically. To send
verification, password recovery and e-mail-change messages, configure the
[`SMTP_*` settings](/Tivio/reference/configuration/#e-mail), set
`ENABLE_EMAIL_AUTOCONFIRM=false` and restart the container.

## Account imports

Run `docker exec -it tivio tivio import-account` from a trusted terminal on
the server. The importer reads your password interactively and sends it
directly to Nuvio Cloud sign-in and the local sign-in service. It keeps
temporary tokens and account data in a private directory and removes them
when it exits.

If the same e-mail already exists on the server, the importer asks before it
resets the local password and replaces the app data. It transfers profiles,
add-ons, library data, watch progress, settings, collections, tracker
preferences, avatars and covers. Plugins of the Nuvio Cloud account
are not transferred: Tivio does not sync them. Afterwards, sign in on each app and
reconnect security factors, devices, trackers and providers.

## API access

Signed-in accounts can access their own account and sync data. The service
role performs maintenance. Public endpoints expose service health, the avatar
catalog, TV sign-in and backend discovery. Discovery returns the public URL,
the publishable key and capability flags, never administrative credentials.
