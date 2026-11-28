---
title: Upgrade from Nuvio self-host
description: What the migration from Nuvio self-host to Tivio does automatically, what stays the same, and what to check in your reverse proxy.
---

Tivio is based on Nuvio self-host. An existing installation keeps its data,
its secrets, its Backend URL and the connection to your reverse proxy. The
apps keep working without a change.

## Steps

1. **Back up with the old launcher**, before you touch the checkout:

   ```sh
   ./nuvio backup
   ```

2. **Update the checkout.** If it still points at another repository, point
   it at Tivio first:

   ```sh
   git remote set-url origin https://github.com/Arrgh106/Tivio
   git pull --ff-only
   ```

   If `git pull --ff-only` refuses, the checkout has commits that Tivio does
   not have. Resolve that before you continue.

3. **Get the image.** Run `./tivio pull` for the published image, or rebuild a
   local one with `docker build -t tivio:local services/tivio` if `.env` has
   `TIVIO_IMAGE=tivio:local` (see [Updating](/Tivio/operations/updating/)).

4. **Start with the new launcher:**

   ```sh
   ./tivio up
   ```

5. **Check:**

   ```sh
   ./tivio doctor
   ```

## What `./tivio` does automatically

On its first run, before anything else, the launcher migrates the old
installation:

- **Settings.** Every `NUVIO_X` line in `.env` becomes `TIVIO_X`, with the same
  value. If both exist, the `TIVIO_X` value wins and the `NUVIO_X` line is
  removed. Comments and the order of the other lines stay as they are.
- **A backup of `.env`.** The previous file is kept as `.env.bak-<time>`.
- **Volumes.** `TIVIO_VOLUME_PREFIX=nuvio` is added, so Tivio uses the existing
  `nuvio_*` Docker volumes. No data is copied. An installation is also
  recognized as old when it has no `NUVIO_*` lines but a Docker volume
  `nuvio_storage-data` exists.
- **Proxy network.** In external-proxy mode, `TIVIO_PROXY_NETWORK=nuvio-proxy`
  is added if no network was set, so the old network stays in use.
- **Old containers.** The Compose project is now called `tivio`. The
  containers of the former project `nuvio` (`nuvio-<service>-1`) are removed
  so that the new ones can take over the ports. The volumes are kept. The new
  containers are named `tivio-<service>-1`.

The migration runs only when something has to change. A second run changes
nothing.

## What stays the same

- Your data: database, uploaded files, Caddy certificates.
- All secrets in `.env`, including `TIVIO_SECRET_KEY`.
- The Backend URL, the publishable key and the discovery endpoint
  `/.well-known/nuvio`. The apps do not notice the rename.
- App build settings such as `NUVIO_SUPABASE_URL` in the Nuvio app projects.
  They belong to the apps and keep their names.
- Your backups. Old backups named `nuvio-…` are restored with
  `./tivio restore` like new ones (`tivio-…`), checksums included.

## Old names that still work for one release

| Old | New |
| --- | --- |
| `./nuvio <command>` | `./tivio <command>`. `./nuvio` forwards every command and prints a notice. |
| `NUVIO_*` in `.env` | `TIVIO_*`, migrated automatically |
| Gateway alias `nuvio-gateway` | `tivio-gateway` |
| Backups `backups/nuvio-…` | `backups/tivio-…` |

Switch scripts, cron jobs and your proxy configuration to the new names. The
old ones will be removed in a later release.

## Your reverse proxy

Only external-proxy mode is affected. Bundled Caddy needs no change.

- **Proxy on the host** (forwarding to `127.0.0.1:8080`): nothing changes.
- **Proxy in Docker**, for example Nginx Proxy Manager or Traefik: the network
  stays `nuvio-proxy`, and your proxy container stays attached to it. The
  gateway answers to both `nuvio-gateway` and `tivio-gateway` on that network.

In Nginx Proxy Manager, change the **Forward Hostname** of the proxy host from
`nuvio-gateway` to `tivio-gateway` when convenient. The port stays `80`.
Nothing else changes, and the network can keep its old name.

See [Behind an existing reverse proxy](/Tivio/install/external-proxy/) for the
full configuration.

## If something goes wrong

Restore the backup from step 1 with the new launcher:

```sh
./tivio restore backups/nuvio-<time>-<id> --yes
```

`./tivio restore` takes a safety backup of the current state first. See
[Backup and restore](/Tivio/operations/backup-restore/).
