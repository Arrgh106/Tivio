# Security

## Report a vulnerability

[Report a vulnerability privately through GitHub Security Advisories](https://github.com/Arrgh106/Tivio/security/advisories/new).
Include the affected version, reproduction steps, and the possible impact.
Please do not open a public issue for security problems.

## Deployment checklist

- Let the container generate its secrets on the first start
  (`/config/secrets.env`); never put secrets into a template, a file in Git
  or a screenshot.
- Keep `/config` on a local disk or cache path, and keep a copy of
  `secrets.env` apart from the backups.
- Let your reverse proxy terminate HTTPS and renew the certificate, or use
  the bundled HTTPS mode.
- Never forward the container's HTTP port to the internet. Only the reverse
  proxy should reach it (loopback, a shared Docker network, or at least a
  port closed to guests and untrusted LAN devices): Tivio's sign-in limits
  trust `X-Forwarded-For`.
- Avoid host networking: it puts the internal service ports on the host's
  loopback interface. Postgres is never published.
- Use the publishable key shown by `docker exec tivio tivio credentials` in
  the Nuvio apps. Keep `SERVICE_ROLE_KEY` and the database passwords on the
  server.
- Keep public sign-up off on a public domain (`DISABLE_SIGNUP=true`, the
  default); `tivio doctor` warns otherwise.
- Run `docker exec tivio tivio doctor` after installation, configuration
  changes and updates.
- Create and verify a backup before updating. Store backups securely; they
  contain account records and Storage files.
- Keep the automatic safety backup until a restore has been verified, and
  only restore backups you trust: a restore runs as the database superuser.
- Keep the host operating system and Docker Engine updated.

## The container

Every service of the container runs as its own non-root user and listens on
loopback inside the container; only its Caddy is reachable from outside.
The start script treats `/config` as untrusted input, because its owner
(`PUID`) is not root inside the container: it opens files there without
following links, reads only the documented settings and refuses files and
folders with an unexpected owner. Details:
[aio/README.md](aio/README.md) and the
[security page](https://arrgh106.github.io/Tivio/reference/security/).

## Tivio web interface

Tivio (`services/tivio`) replaces the account dashboard and is reached only
through the container's Caddy. Its secrets (`TIVIO_SECRET_KEY`,
`TIVIO_DB_PASSWORD`, the service-role key) live only in
`/config/secrets.env` on the server.

`TIVIO_SECRET_KEY` encrypts the stored source credentials (and the session
cookie). Back it up together with `secrets.env`, and never change it: with a
different key the encrypted data in the database and in backups can no longer
be read.

## Email authentication

By default, the backend confirms new email addresses automatically. To send
verification, password recovery, and email-change messages, configure the
`SMTP_*` settings (container variables or `/config/overrides.env`), set
`ENABLE_EMAIL_AUTOCONFIRM=false`, and restart the container.

## Secrets

The container generates fresh secrets for each installation and writes them
to `/config/secrets.env`, owned by `PUID` with file mode `0600`. The
service-role key and database credentials grant administrative access to
account data.

## Account imports

Import your Nuvio Cloud account from a trusted terminal on the self-hosted
server (`docker exec -it tivio tivio import-account`). The importer reads your
password interactively, then sends it directly to Nuvio Cloud sign-in and the
local sign-in service. It keeps temporary sign-in tokens and account data in a
private directory and removes them when it exits.

The Nuvio Cloud publishable key (`TIVIO_CLOUD_PUBLISHABLE_KEY`) is public app
configuration for the initial account sign-in. Administrative operations use
a separate service-role key that stays on the server. After sign-in, the
importer downloads the data that belongs to the authenticated account.

If the same email already exists on the server, the importer asks for
confirmation before it resets the local password and replaces the app data.
It transfers profiles, add-ons, plugins, library data, watch progress,
settings, collections, tracker preferences, avatars, and covers. When the
import finishes, sign in on each client and reconnect security factors,
devices, trackers, and providers.

## API access

Signed-in accounts can access their own account and synchronization data. The
service role performs maintenance operations. Public endpoints expose service
health, the avatar catalog, TV sign-in, and backend discovery. The discovery
endpoint returns the public URL, publishable client key, and capability flags.
It does not return administrative credentials.
