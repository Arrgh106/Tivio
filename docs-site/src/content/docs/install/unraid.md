---
title: Unraid
description: Install Tivio on Unraid with the All-in-One template, or with the Compose-based launcher.
---

The easiest way to run Tivio on Unraid is the **All-in-One template**: one
container with the complete backend, set up through the Unraid Docker page
like any other app. It works with Nginx Proxy Manager or any other reverse
proxy. Follow [All-in-One container](/Tivio/install/all-in-one/): it covers the
template, the path for `/config` (a cache or disk path, not `/mnt/user`), the
stop timeout, the first admin, HTTPS mode and the move from Compose.

Tivio is not listed in Community Applications yet. Until then, add the
template with its link: `https://raw.githubusercontent.com/Arrgh106/Tivio/main/unraid/tivio-aio.xml`.

## Alternative: Docker Compose

If you prefer separate services, or already run Tivio with Compose, Tivio
installs on Unraid the same way as on any Linux server: with the repository
and the `./tivio` launcher, which uses Docker Compose. The rest of this page
describes that variant.

### Before you start

Open a terminal on the Unraid server (web terminal or SSH) and check the
tools the launcher needs:

```sh
docker compose version
git --version
openssl version
curl --version
```

All four must work. If `docker compose` is missing, install a plugin that
provides the Docker Compose CLI, for example **Docker Compose Manager** from
Community Applications.

### Install

Clone the repository onto the array or a pool, not into the root file system,
which Unraid keeps in RAM. An `appdata` share is a good place:

```sh
cd /mnt/user/appdata
git clone https://github.com/Arrgh106/Tivio tivio
cd tivio
```

Then follow [Docker Compose](/Tivio/install/docker-compose/) from step 3 on.
The database is stored in `volumes/db/data/` inside this folder and the
backups in `backups/`, so both stay on the share.

To use a locally built image (`TIVIO_IMAGE=tivio:local` in `.env`), run `docker build -t tivio:local services/tivio` before `./tivio up`; otherwise Compose tries to pull it.

### With Nginx Proxy Manager on Unraid

Most Unraid servers already run a reverse proxy such as Nginx Proxy Manager on
ports 80 and 443. Use external-proxy mode:

```sh
./tivio setup --domain tivio.example.com --proxy external
./tivio up
docker network connect tivio-proxy <npm-container>
```

In Nginx Proxy Manager, forward the host to `tivio-gateway`, port `80`, scheme
`http`, with Websockets Support on. Details are in
[Behind an existing reverse proxy](/Tivio/install/external-proxy/#nginx-proxy-manager).

:::caution
`docker network connect` attaches the running container. When Unraid
recreates the Nginx Proxy Manager container, for example after an update or
a template change, check that it is still on the `tivio-proxy` network and
connect it again if needed.
:::

### Starting after a reboot

The Tivio containers use the restart policy `unless-stopped`, so Docker starts
them again when the Docker service comes up. Run `./tivio doctor` after a
reboot to check that everything is healthy.

### Updates and backups

The Unraid Docker page shows the Tivio containers, but do not update or
recreate them from there. Use the launcher, as described in
[Updating](/Tivio/operations/updating/) and
[Backup and restore](/Tivio/operations/backup-restore/).
