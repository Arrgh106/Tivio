---
title: Security
description: How to report a vulnerability, the deployment checklist and the security model of Tivio.
---

## Report a vulnerability

[Report a vulnerability privately through GitHub Security Advisories](https://github.com/Arrgh106/Tivio/security/advisories/new).
Include the affected version, reproduction steps and the possible impact.
Please do not open a public issue for security problems.

## Deployment checklist

- Run `./tivio setup` to generate unique deployment secrets.
- Store `.env`, backups, database files and Storage files outside Git.
- Publish ports `80` and `443` through the bundled Caddy or an existing HTTPS
  reverse proxy.
- In external-proxy mode, let that proxy obtain and renew the TLS certificate.
- Keep the external-proxy gateway bound to localhost or the dedicated proxy
  Docker network (`TIVIO_PROXY_NETWORK`, default `tivio-proxy`).
- Do not publish the Postgres port: the database is reachable only inside the
  Compose network.
- Keep `SERVICE_ROLE_KEY`, `SUPABASE_SECRET_KEY` and the database credentials
  on the server.
- Use the publishable key shown by `./tivio credentials` in the apps.
- Keep public sign-up off on a public domain (`DISABLE_SIGNUP=true`, the
  default for new installations). `./tivio doctor` warns otherwise.
- Run `./tivio doctor` after installation, configuration changes and updates.
- Create and verify a backup before updating.
- Store backups securely. They contain account records and Storage files.
- Keep the automatic safety backup until a restore has been verified.
- Keep the host operating system and Docker Engine updated.

## All-in-One container

The [All-in-One container](/Tivio/install/all-in-one/) needs a few extra
precautions. In proxy mode Tivio trusts `X-Forwarded-For` over two hops, so
only the reverse proxy may reach its HTTP port, for example through a shared
Docker network without a published port, or a firewall rule. Otherwise a LAN
client could forge its address and dodge the rate limits. Avoid host
networking: it puts the internal service ports (`5432`, `3000`, `9999` and
others) on the host's loopback interface. The secrets are in
`/config/secrets.env`; keep `/config` on a disk or cache path. Only restore
backups you trust.

## Secrets

`./tivio setup` generates fresh secrets for each deployment and writes them to
`.env` with file mode `0600`. The service-role key and the database
credentials grant administrative access to all account data.

`TIVIO_SECRET_KEY` encrypts the stored source credentials and the session
cookie. Back it up together with `.env`, and never change it: with a different
key the encrypted data in the database and in backups can no longer be read.

## The Tivio service

The Tivio service image (built from `services/tivio`) is distroless, runs as a non-root
user and contains no shell. In local mode its port binds to `127.0.0.1`. With
a domain, requests reach it only through the gateway.

- **Sign-in limits.** Failed sign-ins and invitation attempts are limited per
  e-mail address and per client IP. The client IP comes from
  `X-Forwarded-For`, so [`TIVIO_PROXY_HOPS`](/Tivio/reference/configuration/#tivio_proxy_hops)
  must match the number of proxies.
- **Invitation and reset links** work once and expire. Proxies may log them;
  keep access logs private.
- **Source credentials** are encrypted with AES-256-GCM, bound to their row.
  Nobody can read them back in the web UI, not even the admin; they can only
  be replaced. The Jellyfin admin API key of a source never leaves the
  server, and Jellyfin passwords are not stored at all.
- **Accounts stay apart.** No account sees another account's name, e-mail or
  existence. The owner of a source sees per access only whether it is free,
  theirs or granted to someone else; a recipient sees the source's name and
  type, never its address, owner or credentials.
- **Profiles are ticked explicitly.** No source reaches a profile unless its
  owner or the admin chose it for that profile.
- **Network access.** Sources of non-admin accounts may only reach public
  addresses, checked after DNS resolution, without following redirects, also
  after the admin accepted them. Only admin-owned sources (including those
  the admin creates for an account) may reach private addresses. See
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

## E-mail authentication

By default, the backend confirms new e-mail addresses automatically. To send
verification, password recovery and e-mail-change messages, configure the
`SMTP_*` settings in `.env`, set `ENABLE_EMAIL_AUTOCONFIRM=false` and run
`./tivio up`.

## Account imports

Run `./tivio import-account` from a trusted terminal on the server. The
importer reads your password interactively and sends it directly to Nuvio
Cloud sign-in and the local sign-in service. It keeps temporary tokens and
account data in a private directory and removes them when it exits.

If the same e-mail already exists on the server, the importer asks before it
resets the local password and replaces the app data. It transfers profiles,
add-ons, plugins, library data, watch progress, settings, collections,
tracker preferences, avatars and covers. Afterwards, sign in on each app and
reconnect security factors, devices, trackers and providers.

## API access

Signed-in accounts can access their own account and sync data. The service
role performs maintenance. Public endpoints expose service health, the avatar
catalog, TV sign-in and backend discovery. Discovery returns the public URL,
the publishable key and capability flags, never administrative credentials.
