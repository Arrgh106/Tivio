---
title: Configuration
description: Every setting of the Tivio container, its default, and where to set it.
---

## Where settings come from

The container reads its settings from four places. Later ones win:

1. the defaults of the image (`aio/defaults.env` in the repository, the
   values in the tables below), and the values that follow from the proxy
   mode and the public address;
2. `/config/imported.env`: the settings of an `import.env` taken over on the
   first start (see
   [Move to another host](/Tivio/operations/backup-restore/#move-to-another-host));
3. `/config/overrides.env`: one `KEY=value` per line, written by you;
4. container variables with the same name (the Unraid template, `-e`, the
   `environment` of a `compose.yml`).

Only the names on this page count. Any other name in `overrides.env` or
`import.env` is skipped with a warning in the log, and other container
variables are not passed to the services. After a change, restart the
container (for container variables: recreate it, which Unraid does on
**Apply**).

Secrets are not settings: the container generates them on the first start
and keeps them in `/config/secrets.env` (see [Secrets](#secrets)).

## Container

These are read by the container itself, as container variables only.

| Variable | Default | Meaning |
| --- | --- | --- |
| `PUID` | `99` | User id that owns `/config` and its files (Unraid: `nobody`). |
| `PGID` | `100` | Group id of `/config` (Unraid: `users`). |
| `TZ` | empty | Time zone; used as `TIVIO_TIMEZONE` unless that is set. |

## Public address and proxy

| Variable | Default | Meaning |
| --- | --- | --- |
| `TIVIO_DOMAIN` | none | Public host name, for example `tivio.example.com`, without `https://`. Set it or `TIVIO_PUBLIC_URL`. |
| `TIVIO_PUBLIC_URL` | none | `scheme://host[:port]` without a path, when the public URL is not `https://TIVIO_DOMAIN`, for example `http://192.168.1.10:8080` without a domain. |
| `TIVIO_PROXY_MODE` | `external` | `external`: behind a reverse proxy on container port `80`. `bundled`: HTTPS through the bundled Caddy on `80`/`443` with a certificate for `TIVIO_DOMAIN`, see [HTTPS mode](/Tivio/install/all-in-one/#https-mode). |
| `TIVIO_PROXY_HOPS` | `2` (external), `1` (bundled) | Reverse proxies in front of Tivio, see [below](#tivio_proxy_hops). |

The domain or URL is evaluated on every start. Changing it changes the issuer
of all tokens, so every device has to sign in again.

From the public URL the container derives `SUPABASE_PUBLIC_URL`,
`API_EXTERNAL_URL`, `SITE_URL`, `ADDITIONAL_REDIRECT_URLS`,
`MAILER_EXTERNAL_HOSTS`, `WEBAUTHN_RP_ID` and `WEBAUTHN_RP_ORIGINS` on every
start. They are settings too, so a value in `overrides.env` or a container
variable would win, but there is no reason to set them.

### `TIVIO_PROXY_HOPS`

Tivio limits failed sign-ins and invitation attempts per client IP. Behind
reverse proxies it reads the client IP from `X-Forwarded-For`, where every
proxy appends the address it received the request from. The value says how
many proxies sit in front of Tivio, the container's own Caddy included:

- `TIVIO_PROXY_MODE=external` (Nginx Proxy Manager, Traefik, Nginx … in front
  of Caddy): `2`
- `TIVIO_PROXY_MODE=bundled` (Caddy alone): `1`
- no reverse proxy in front of the container's port (`TIVIO_PUBLIC_URL`
  pointing at the container directly): set `1`

If more proxies are chained, for example a CDN, add one per proxy and make
sure each of them appends to `X-Forwarded-For`. A value that is too small
makes all clients share the address of one proxy, so one client's failed
attempts lock out everyone. A value that is too large lets clients forge
their address. The same happens when clients can reach the container's port
without the proxy, so keep that port closed to them, see
[Behind an existing reverse proxy](/Tivio/install/external-proxy/#client-addresses).

## Tivio

| Variable | Default | Meaning |
| --- | --- | --- |
| `TIVIO_TIMEZONE` | `Europe/Berlin` (or `TZ`) | IANA zone in which the web UI shows and accepts all times. Stored and sent as UTC. An unknown name stops the start. |
| `TMDB_API_KEY` | empty | TMDB v3 API key. Maps the IMDb ids the apps send to TMDB ids when looking up titles. Optional; last fallback when neither the profile nor Root (**Administration → Integrations**) nor profile 1 has a TMDB key. |
| `RUST_LOG` | empty: `info` | Log filter, for troubleshooting only, for example `tivio=debug`. Debug logs are verbose, so remove it again afterwards. Tivio's logs never contain keys or tokens. Only letters, digits and `_ = , : . -` are allowed; any other value is ignored with a warning in the container log. |
| `TIVIO_GEO_DB` | `/usr/share/tivio/dbip-country-lite.mmdb` | Offline country database (DB-IP Lite Country, mmdb) for the geo restriction of the [Mediathek](/Tivio/guides/sources/#mediathek). The image ships it; set this only to use another file. Without a readable file the country of a device stays unknown and the Mediathek offers its streams with the note. |
| `TIVIO_MEDIATHEK_LIST_URL` | `https://liste.mediathekview.de/Filmliste-akt.xz` | Where Tivio fetches the film list of the Mediathek. For tests; leave it unset. |
| `TIVIO_TERMS_URL` | empty: `https://arrgh106.github.io/Tivio/de/terms/` | Where `<public URL>/terms` redirects (the apps link it at sign-up). An `http(s)` URL; anything else stops the start. Without a setting the [project page](/Tivio/terms/) (German version), which explains that the server is not part of the Tivio project and that you as the operator are responsible; as an operator you should publish your own terms. On Unraid: **Terms page (optional)**. |
| `TIVIO_PRIVACY_URL` | empty: `https://arrgh106.github.io/Tivio/de/privacy/` | Where `<public URL>/privacy` redirects (the apps link it under Settings → About). Like `TIVIO_TERMS_URL`; without a setting the [project page](/Tivio/privacy/) (German version) with the same notice. On Unraid: **Privacy page (optional)**. |

The Root account needs no setting: it is set up in the web UI with the setup
code from the container log, see
[First setup](/Tivio/guides/administration/#first-setup). The former
`TIVIO_BOOTSTRAP_ADMIN_EMAIL` no longer exists and is ignored; remove it
from the container settings.

The tile pictures Tivio makes for collection folders from a logo (see
[Collections](/Tivio/guides/administration/#collections)) are kept in
`/config/tivio/tiles`. The container sets this itself
(`TIVIO_TILE_CACHE_DIR`, not a setting of this page); the folder is a cache:
deleting it is harmless, Tivio draws the pictures again when the apps ask
for them.

Only Root sources may reach private (LAN) addresses. The container has no
setting that lifts this for all accounts, see
[Which addresses Tivio may reach](/Tivio/guides/sources/#which-addresses-tivio-may-reach).

## Home network playback

| Variable | Default | Meaning |
| --- | --- | --- |
| `TIVIO_HOME_NETWORKS` | empty | Further networks that count as the home network, in CIDR notation and comma-separated, for example `2001:db8:1234::/48` (an IPv6 prefix) or `2001:db8:1234::/48, 203.0.113.0/29`. Optional. On Unraid: the field **Home networks (optional)** under **Show more settings**. |

Private addresses and the own public IP (the DNS answer for the host of
`TIVIO_PUBLIC_URL`) always count as the home network; `TIVIO_HOME_NETWORKS`
adds to them and never narrows them. An entry that is not a network in CIDR
notation stops the start. See
[Home network playback](/Tivio/guides/home-network/#how-tivio-recognises-the-home-network).

## Nuvio Cloud import

| Variable | Default | Meaning |
| --- | --- | --- |
| `TIVIO_CLOUD_URL` | `https://api.nuvio.tv` | Official Nuvio Cloud, the source of `tivio import-account`. |
| `TIVIO_CLOUD_PUBLISHABLE_KEY` | the cloud's public key | The cloud's publishable key. Public client configuration, not a secret. |

## Sign-up and auth

| Variable | Default | Meaning |
| --- | --- | --- |
| `DISABLE_SIGNUP` | `true` | Turns GoTrue's public sign-up off. Required on a public domain. Also blocks anonymous sign-ins. |
| `ENABLE_ANONYMOUS_USERS` | `false` | Anonymous sign-ins, needed by the QR sign-in of the TV app. See [Connect the apps](/Tivio/guides/connect-apps/#sign-in-with-e-mail-and-password). |
| `ENABLE_EMAIL_SIGNUP` | `true` | Keep `true`: it also switches e-mail and password sign-in on. |
| `ENABLE_EMAIL_AUTOCONFIRM` | `true` | Confirms new e-mail addresses automatically until SMTP is configured. |
| `ENABLE_PHONE_SIGNUP` | `false` | Sign-up with a phone number. |
| `ENABLE_PHONE_AUTOCONFIRM` | `false` | Confirms phone numbers automatically. |
| `PASSWORD_MIN_LENGTH` | `10` | GoTrue's minimum password length. Passwords set in Tivio always need 10. |
| `JWT_EXPIRY` | `7200` | Lifetime of an access token in seconds. |
| `AUTH_REFRESH_TOKEN_ROTATION_ENABLED` | `true` | A refresh token is replaced on every use. |
| `AUTH_REFRESH_TOKEN_REUSE_INTERVAL` | `120` | Seconds in which a replaced refresh token still works. |
| `RATE_LIMIT_TOKEN_REFRESH` | `150` | GoTrue's limit for token refreshes. |
| `RATE_LIMIT_ANONYMOUS_USERS` | `600` | GoTrue's limit for anonymous sign-ins. |
| `RATE_LIMIT_VERIFY` | `3000` | GoTrue's limit for verifications. |
| `RATE_LIMIT_HEADER` | `X-Forwarded-For` | Header from which GoTrue takes the client address for its limits. |
| `MFA_TOTP_ENROLL_ENABLED` | `true` | Accounts may add an authenticator app. |
| `MFA_TOTP_VERIFY_ENABLED` | `true` | Sign-in with an authenticator app. |
| `MFA_MAX_ENROLLED_FACTORS` | `10` | Maximum number of factors per account. |
| `PASSKEY_ENABLED` | `false` | Passkeys (WebAuthn). |
| `WEBAUTHN_RP_DISPLAY_NAME` | `Tivio` | Name shown for passkeys. |
| `MAILER_SECURE_EMAIL_CHANGE_ENABLED` | `true` | An e-mail change must be confirmed on the old and the new address. |
| `MAILER_URLPATHS_CONFIRMATION`, `MAILER_URLPATHS_INVITE`, `MAILER_URLPATHS_RECOVERY`, `MAILER_URLPATHS_EMAIL_CHANGE` | `/auth/v1/verify` | Paths of the links in GoTrue's mails. |

## E-mail

GoTrue sends its own mails (verification, password recovery, e-mail change)
through SMTP. The defaults are placeholders that send nothing. To send mails,
set these and `ENABLE_EMAIL_AUTOCONFIRM=false`.

| Variable | Default | Meaning |
| --- | --- | --- |
| `SMTP_HOST` | `supabase-mail` | Mail server. |
| `SMTP_PORT` | `2500` | Its port. |
| `SMTP_USER` | `fake_mail_user` | User name. |
| `SMTP_PASS` | `fake_mail_password` | Password. Keep it in `overrides.env` or a masked container variable. |
| `SMTP_ADMIN_EMAIL` | `admin@example.com` | Sender address. |
| `SMTP_SENDER_NAME` | `Tivio` | Sender name. |

## Database, Storage and API

Keep these as they are unless you know why to change them.

| Variable | Default | Meaning |
| --- | --- | --- |
| `POSTGRES_DB` | `postgres` | Name of the database. It listens inside the container only. |
| `GLOBAL_S3_BUCKET` | `tivio` | Storage bucket of the files. |
| `STORAGE_TENANT_ID` | `tivio` | Storage tenant. |
| `REGION` | `local` | Storage region. |
| `FUNCTIONS_VERIFY_JWT` | `false` | The Edge Functions check tokens themselves. |
| `PGRST_DB_SCHEMAS` | `public,storage,graphql_public` | Schemas PostgREST publishes. |
| `PGRST_DB_MAX_ROWS` | `1000` | Maximum rows per PostgREST answer. |
| `PGRST_DB_EXTRA_SEARCH_PATH` | `public` | Extra search path of PostgREST. |
| `IMGPROXY_AUTO_WEBP` | `true` | imgproxy answers with WebP where the client accepts it. |

## Not supported: keep empty

Asymmetric and opaque API keys are not supported: only the HS256 `ANON_KEY`
and `SERVICE_ROLE_KEY` are. The API gateway refuses to start when
`SUPABASE_PUBLISHABLE_KEY` or `SUPABASE_SECRET_KEY` is set, and Tivio refuses
to start when `JWT_KEYS` is set. Leave all of these empty:
`SUPABASE_PUBLISHABLE_KEY`, `SUPABASE_SECRET_KEY`, `JWT_KEYS`, `JWT_JWKS`,
`ANON_KEY_ASYMMETRIC`, `SERVICE_ROLE_KEY_ASYMMETRIC`.

## Secrets

The container keeps these in `/config/secrets.env` (owner `PUID`, mode
`0600`). On the first start it takes them from container variables or from
`/config/import.env` and generates the missing ones. After that the file is
authoritative: a container variable with a different value stops the start.

| Secret | Meaning |
| --- | --- |
| `TIVIO_SECRET_KEY` | 64 hex characters, AES-256-GCM key for stored source credentials and the session cookie. **Never change it.** With a different key the encrypted data in the database and in backups can no longer be read. |
| `TIVIO_DB_PASSWORD` | Password of the `tivio_app` database role. |
| `JWT_SECRET` | Signs all tokens. |
| `ANON_KEY` | The publishable key for the apps (`tivio credentials`). Public client configuration. |
| `SERVICE_ROLE_KEY` | Administrative key. Keep it on the server. |
| `POSTGRES_PASSWORD` | Password of the database administrators (`supabase_admin`, `postgres`). Only the database service gets it. |
| `AUTH_DB_PASSWORD`, `REST_DB_PASSWORD`, `STORAGE_DB_PASSWORD` | Passwords of the database roles of Auth (`supabase_auth_admin`), the REST API (`authenticator`) and Storage (`supabase_storage_admin`). Each start sets them in the database. |
| `S3_PROTOCOL_ACCESS_KEY_ID`, `S3_PROTOCOL_ACCESS_KEY_SECRET` | Keys of Storage's S3 protocol. |

Back up `secrets.env` separately from the backups, see
[Backup and restore](/Tivio/operations/backup-restore/#keep-secretsenv-safe-separately).
