---
title: Docker container
description: Run Tivio as one Docker container on any 64-bit Linux host, with docker run or a one-service compose.yml.
---

The image `ghcr.io/arrgh106/tivio` runs the complete Tivio backend in a
single container: database, authentication, API gateway, storage, image
proxy, edge functions and the Tivio web UI. It exists for `amd64` and
`arm64`. On Unraid, use the template, see [Unraid](/Tivio/install/unraid/).
This page covers every other Docker host and what is the same everywhere.

## What you need

- A 64-bit Linux system with Docker (`amd64` or `arm64`). On a Raspberry Pi
  this means a 64-bit operating system; a 32-bit one cannot run the image.
- A reverse proxy for HTTPS, for example Nginx Proxy Manager, Caddy, Traefik
  or Nginx, and a domain that points at it. Without a proxy, use
  [HTTPS mode](#https-mode).
- An empty folder for `/config` on a local disk. A network or FUSE file
  system is slow and can break the database's file locking.

## Start the container

The container needs a folder for `/config`, one published port (container
port `80`), your domain and a stop timeout of 60 seconds. `PUID` and `PGID`
are the user and group that own `/config` on the host (`id -u`, `id -g`).

### With `docker run`

```sh
mkdir -p /srv/tivio
docker run -d --name tivio \
  --restart unless-stopped \
  --stop-timeout 60 \
  -p 8080:80 \
  -v /srv/tivio:/config \
  -e TIVIO_DOMAIN=tivio.example.com \
  -e PUID=1000 -e PGID=1000 \
  -e TZ=Europe/Berlin \
  ghcr.io/arrgh106/tivio:latest
```

### With a `compose.yml`

The same container as a single Compose service, for hosts where you manage
containers with `docker compose`:

```yaml title="compose.yml"
services:
  tivio:
    image: ghcr.io/arrgh106/tivio:latest
    container_name: tivio
    restart: unless-stopped
    stop_grace_period: 60s
    ports:
      - "8080:80"
    volumes:
      - /srv/tivio:/config
    environment:
      TIVIO_DOMAIN: tivio.example.com
      PUID: "1000"
      PGID: "1000"
      TZ: Europe/Berlin
```

Start it with `docker compose up -d`. `stop_grace_period` is Compose's name
for `--stop-timeout`.

### On the first start

The first start takes a minute: the database is initialised and the
migrations run. Tivio generates its keys and stores them in
`/config/secrets.env`. The container is ready when this reports no failure:

```sh
docker exec tivio tivio doctor
```

Keep the name `tivio`: the commands in this documentation use it. Point your
reverse proxy at `http://<host IP>:8080`, see
[Behind a reverse proxy](/Tivio/install/external-proxy/).

Open the web UI through the public address, for example
`https://tivio.example.com/manage` (`docker exec tivio tivio credentials`
prints it), not through `http://<host IP>:8080`. Tivio accepts the sign-in
form only from its public address (`TIVIO_PUBLIC_URL`, derived from
`TIVIO_DOMAIN`); through the host port the sign-in fails with “This request
did not come from this page”. The published port is only for the reverse
proxy.

:::caution[Only the proxy should reach the port]
Tivio limits failed sign-ins per client IP and reads that IP from
`X-Forwarded-For`, trusting two hops (your proxy and Tivio's own Caddy). A
client that calls the published port directly can put any address into that
header and dodge the limit. Never forward the port to the internet. When the
proxy runs on the same host, publish the port on loopback only
(`-p 127.0.0.1:8080:80`). When the proxy runs in Docker, put both containers
into a shared Docker network and publish no port at all: the proxy then
forwards to `tivio`, port `80`.
:::

The stop timeout matters: when the container stops, Postgres writes a
checkpoint and shuts down cleanly. Docker's default of 10 seconds can kill it
mid-shutdown on a slow disk or a Raspberry Pi; the next start then replays
the write-ahead log, which works but takes longer.

### Without a domain

Set `TIVIO_PUBLIC_URL` (for example `http://192.168.1.10:8080`) instead of
`TIVIO_DOMAIN`. When no reverse proxy is in front, also set
`TIVIO_PROXY_HOPS=1`. The web UI is then opened at exactly that address
(`http://192.168.1.10:8080/manage`).

## Set up Root

The server is administered by **Root**, an account of its own for the web UI
(no profiles, no sign-in in the apps). On the first start the container
writes a **setup code** to its log, in a line with
`TIVIO EINRICHTUNGSCODE`:

```sh
docker logs tivio
docker exec tivio tivio setup-code   # prints only the code
```

Open the web UI at the public address (`https://<your domain>/manage`, or
your `TIVIO_PUBLIC_URL` followed by `/manage`; `tivio credentials` prints
it). Until Root exists, every page leads to the setup page: enter the code,
a user name (for example `root`) and a long random password, for example
from a password manager. Root then signs in on the normal sign-in page with
its user name. A forgotten Root password:

```sh
docker exec -it tivio tivio root-password
```

Details: [Administration](/Tivio/guides/administration/#first-setup). Root
creates all other accounts with invitation links. To bring your own Nuvio
Cloud account along, import it with
`docker exec -it tivio tivio import-account`.

`docker exec tivio tivio credentials` prints the backend address and
the publishable key for the apps, see [Connect the apps](/Tivio/guides/connect-apps/).

## HTTPS mode

Without a reverse proxy, the container can get its own certificate. It needs
the ports 80 and 443 for itself, so give it its own IP address (a macvlan or
ipvlan network, `br0` in Unraid) or publish both ports when nothing else on
the host uses them. Set:

| Variable | Value |
| --- | --- |
| `TIVIO_PROXY_MODE` | `bundled` |
| `TIVIO_DOMAIN` | your host name, for example `tivio.example.com` |

Publish the ports `80` and `443` (`-p 80:80 -p 443:443`), make the domain
point at that address and make the ports reachable from the internet. Caddy
requests a certificate and keeps it in `/config/caddy`. In this mode exactly
one proxy (Caddy) sits in front of Tivio; `TIVIO_PROXY_HOPS` is set to `1`
automatically.

:::caution[Avoid host networking]
With `--network host` every internal service of the container listens on the
host's loopback interface:

| Port | Service |
| --- | --- |
| `3000` | PostgREST (its admin port `3001` on `::1`) |
| `5000` | Storage |
| `5001` | imgproxy |
| `5432` | Postgres |
| `8000` | API gateway |
| `8080` | Tivio |
| `9000` | Edge Functions |
| `9999` | GoTrue |

They listen only on loopback, but any other program on the host can reach
them. Caddy itself listens on `80` (and `443` in HTTPS mode) on all
interfaces. Prefer published ports or an own IP address; use host networking
only if you accept this, and make sure none of these ports is in use already.
:::

## Day-to-day

| Task | Command |
| --- | --- |
| Check health | `docker exec tivio tivio doctor` (`--public` also tests the public URL) |
| Back up | `docker exec tivio tivio backup`, files land in `/config/backups` |
| Restore | `docker exec tivio tivio restore NAME --yes` |
| Show app credentials | `docker exec tivio tivio credentials` |
| Read the log | `docker logs tivio` |

Update by pulling the newer image and recreating the container, see
[Updating](/Tivio/operations/updating/). Migrations run at start. Take a
backup first.

Changing the domain or the public URL changes the issuer of all tokens. After
the change, every device has to sign in again.

To move Tivio to another host, see
[Move to another host](/Tivio/operations/backup-restore/#move-to-another-host).

## Settings

All settings of the [configuration page](/Tivio/reference/configuration/) can
be set as container variables with the same name, for example
`TIVIO_TIMEZONE`. The variable `TZ` is used as time zone. Settings you
prefer to keep in a file go to `/config/overrides.env` (one `KEY=value` per
line). Any name that is not a setting of the configuration page is skipped
with a warning in the log. Secrets are generated and kept in
`/config/secrets.env`. Keep a copy of `/config`, or at least of this file,
with your backups: without `TIVIO_SECRET_KEY` the stored source credentials
cannot be read. Such a copy may contain `/config/tivio/setup-code` while Root
is not set up yet; that code is useless once Root exists, and each start
without Root makes a new one.

## Owners in `/config`

The container sets the owners in `/config` on every start:

| Path | Owner (uid:gid) |
| --- | --- |
| `/config`, `backups`, `exports`, the `.env` files | `PUID:PGID` (99:100 on Unraid) |
| `postgres` | 100:101 |
| `storage` | 9103:9103 |
| `caddy` | 9106:9106 |
| `cache` | 9105:9105 |
| `tivio` (the setup code until Root exists) | 9107:9107 |

The `.env` files directly in `/config` (`secrets.env`, `overrides.env`,
`import.env`) must belong to `PUID`, or to another ordinary user of the host,
whom the container then replaces by `PUID`. A file that belongs to root or to
one of the service users above stops the start: root's files are not handed
to `PUID`, because the owner of `/config` could have moved a root file there.
A file you create as root (for example with `cp` in an Unraid terminal) is
such a file, so give it to `PUID` right away:

```sh
chown 99:100 /mnt/cache/appdata/tivio-aio/overrides.env
```

The container takes a service folder (`postgres`, `storage`, `caddy`,
`cache`, `tivio`) only in two cases: the folder already belongs to that service, or it
is empty (new, or a folder you made in advance). An empty folder of someone
else is removed and created again for the service, so its permissions and
ACLs do not carry over. The container also removes ACLs inside the service
folders on every start. A non-empty folder that
belongs to someone else stops the start. So does a file inside one that
belongs to `PUID` or another user. The container does not hand such files to
the database or the gateway, because the owner of `/config` could have put
them there. The log names the folder and the fix, for example:

```text
tivio-aio: error: /config/postgres belongs to PUID (uid 99), not to postgres (uid 100), and is not empty; only an empty directory is used (it is created again). If it really is the data of postgres (...), run on the host: chown -R 100:101 <host folder of /config>/postgres (see the README). ...
```

This happens mostly after `/config` was copied. A tool that runs as
`nobody:users` makes every folder 99:100, and a copy from another host can
carry other uids. If the folder really holds that service's data, run the
command from the log on the host, as root, with the host folder of `/config`.
On Unraid:

```sh
chown -R 100:101 /mnt/cache/appdata/tivio-aio/postgres
chown -R 9103:9103 /mnt/cache/appdata/tivio-aio/storage
chown -R 9106:9106 /mnt/cache/appdata/tivio-aio/caddy
chown -R 9105:9105 /mnt/cache/appdata/tivio-aio/cache
chown -R 9107:9107 /mnt/cache/appdata/tivio-aio/tivio
```

Then start the container again. To move `/config` to another host, copy it
as root and keep the owners (`cp -a`, `rsync -a` or `tar` as root), or run
these commands after copying. If you copied nothing and do not know where the
folder came from, do not run the command. Move the folder away and look at it
first.

## Limits

- Opaque `sb_…` API keys and `JWT_KEYS`/JWKS are not supported in version 1.
- Studio and Realtime are not included. Realtime answers like a disabled
  service.
- One container, one instance: no clustering.
