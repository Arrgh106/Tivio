---
title: Docker Compose
description: Install Tivio with Docker Compose and the ./tivio launcher, with HTTPS or in local mode.
---

Tivio runs as one Docker Compose deployment, driven by the launcher script
`./tivio` in the repository. Use a domain when apps connect from other
devices, or local mode for testing and access over SSH.

## Requirements

- A 64-bit Linux server (`amd64` or `arm64`)
- Docker Engine with Docker Compose v2
- Git, OpenSSL and curl
- `jq` if you want to import a Nuvio Cloud account

Bundled Caddy uses TCP ports `80` and `443`. If the server already has a
reverse proxy on those ports, use
[external-proxy mode](/Tivio/install/external-proxy/). Keep ports `3000`,
`8000`, `5432` and `6543` private. If a required proxy port is busy, setup
reports the process that uses it before it writes any configuration.

## HTTPS with a domain

1. **Point the domain at the server.** Create an `A` record for IPv4 or an
   `AAAA` record for IPv6:

   ```text
   tivio.example.com -> your server IP
   ```

2. **Clone the repository.**

   ```sh
   git clone https://github.com/Arrgh106/Tivio
   cd Tivio
   ```

3. **Configure Tivio.** Enter the hostname in `tivio.example.com` form:

   ```sh
   ./tivio setup --domain tivio.example.com
   ```

   Setup generates the deployment secrets, writes `.env` (file mode `0600`)
   and configures the domain. It refuses to overwrite an existing `.env`.

4. **Start Tivio.**

   ```sh
   ./tivio up
   ```

   On the first start Tivio initializes the database, applies the
   migrations, seeds the built-in assets and runs health checks. Caddy
   obtains and renews the HTTPS certificate.

5. **Get the connection details.**

   ```sh
   ./tivio credentials
   ```

   ```text
   Tivio web UI:      https://tivio.example.com/manage
   Backend URL:       https://tivio.example.com
   Discovery endpoint: https://tivio.example.com/.well-known/nuvio
   Publishable key:   <generated public key>
   ```

Open the web UI and [create the first admin](/Tivio/guides/accounts-and-profiles/#the-first-admin).
The domain root `/` redirects to `/manage`.

## Local mode

```sh
git clone https://github.com/Arrgh106/Tivio
cd Tivio
./tivio setup
./tivio up
./tivio credentials
```

Local mode uses:

```text
Tivio web UI:      http://localhost:3000/manage
Backend URL:       http://localhost:8000
```

Both ports bind to `127.0.0.1`. To reach a remote server from your computer,
open an SSH tunnel:

```sh
ssh -L 3000:localhost:3000 -L 8000:localhost:8000 user@server
```

Configure a domain before you connect a phone, TV or other device.

## Add a domain later

Point the domain at the server, then switch to bundled Caddy:

```sh
./tivio down
./tivio set-domain tivio.example.com
./tivio up
./tivio credentials
```

Or use an existing reverse proxy instead:

```sh
./tivio down
./tivio set-domain tivio.example.com --proxy external
./tivio up
```

Changing the domain keeps the database, the files and the secrets. The apps
may need to sign in again after the URL changes.

## Setup options

| Option | Effect |
| --- | --- |
| `--domain HOST` | HTTPS deployment for this hostname |
| `--proxy bundled\|external` | Bundled Caddy (default with a domain) or an [existing reverse proxy](/Tivio/install/external-proxy/) |
| `--proxy-port PORT` | Loopback port of the gateway in external mode (default `8080`) |
| `--catalog-url URL` | A different default catalog (`DEFAULT_CATALOG_URL`) |
| `--with-studio` | Enable Supabase Studio (`COMPOSE_PROFILES`) |
| `--with-realtime` | Enable the Realtime service (`COMPOSE_PROFILES`) |
| `--import-account`, `--no-import-account` | Import a Nuvio Cloud account after the first `./tivio up`, or skip the question |

To use a locally built image (`TIVIO_IMAGE=tivio:local` in `.env`), run `docker build -t tivio:local services/tivio` before `./tivio up`; otherwise Compose tries to pull it.

## Launcher commands

| Command | Purpose |
| --- | --- |
| `./tivio setup [options]` | Configure a local or HTTPS deployment |
| `./tivio set-domain HOST [--proxy bundled\|external] [--proxy-port PORT]` | Move an existing deployment to HTTPS |
| `./tivio up` | Start, migrate, seed assets and verify |
| `./tivio down` | Stop the stack without deleting data |
| `./tivio restart` | Restart the stack |
| `./tivio status` | Show service status |
| `./tivio logs [SERVICE]` | Follow logs |
| `./tivio migrate` | Apply migrations and seed assets |
| `./tivio configure` | Apply instance settings from `.env` |
| `./tivio doctor` | Check Tivio, Discovery, Auth, REST, Storage and Functions |
| `./tivio credentials` | Show Tivio, client and Studio details |
| `./tivio import-account [--email EMAIL] [--yes]` | Import an official Nuvio account |
| `./tivio backup` | Back up the database (with Tivio) and local Storage |
| `./tivio restore BACKUP_DIR --yes` | Restore the database and local Storage |
| `./tivio pull` | Pull the pinned container images |

The Compose project is called `tivio`, so the containers are named
`tivio-<service>-1`, for example `tivio-tivio-1`, `tivio-db-1` or
`tivio-caddy-1`.

## Where the data lives

| What | Where |
| --- | --- |
| Settings and secrets | `.env` in the checkout |
| Database | `volumes/db/data/` in the checkout |
| Uploaded files (avatars, covers) | Docker volume `tivio_storage-data` |
| Caddy certificates | Docker volumes `tivio_caddy-data`, `tivio_caddy-config` |
| Backups | `backups/` in the checkout |

## Next steps

- [Accounts and profiles](/Tivio/guides/accounts-and-profiles/)
- [Sources](/Tivio/guides/sources/)
- [Connect the apps](/Tivio/guides/connect-apps/)
- [Backup and restore](/Tivio/operations/backup-restore/)
