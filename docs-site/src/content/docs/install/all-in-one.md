---
title: All-in-One container
description: Run the whole Tivio backend in one Docker container, with the Unraid template or any Docker host.
---

The **All-in-One image** `ghcr.io/arrgh106/tivio-aio` runs the complete Tivio
backend in a single container: database, authentication, API gateway,
storage, image proxy, edge functions and the Tivio web UI. It is made for
platforms that want exactly one container, such as Unraid, and exists for
`amd64` and `arm64`. The [Compose installation](/Tivio/install/docker-compose/)
stays the variant for development and for servers where you prefer separate
services. Both use the same versions, migrations and rules.

## What you need

- A 64-bit Linux system with Docker (`amd64` or `arm64`). On a Raspberry Pi
  this means a 64-bit operating system; a 32-bit one cannot run the image.
- A reverse proxy for HTTPS, for example Nginx Proxy Manager, and a domain
  that points at it. Without a proxy, use [HTTPS mode](#https-mode).
- A folder for `/config` on a disk or cache pool. Not `/mnt/user` on Unraid:
  that path goes through the FUSE layer, which is slow and can break the
  database's file locking.

## Install on Unraid

1. Open the **Docker** tab and click **Add Container**.
2. In **Template**, choose **tivio-aio** once Tivio is listed in Community
   Applications. Until then, paste this link into the template field at the
   bottom of the list and confirm:

   ```text
   https://raw.githubusercontent.com/Arrgh106/Tivio/main/unraid/tivio-aio.xml
   ```

   (or copy `unraid/tivio-aio.xml` from the repository to
   `/boot/config/plugins/dockerMan/templates-user/`).
3. Fill in the fields:

   | Field | Value |
   | --- | --- |
   | Web port | `8080`: where your reverse proxy sends traffic |
   | Config / data | `/mnt/cache/appdata/tivio-aio` |
   | Domain | `tivio.example.com`, the host name of your reverse proxy, without `https://` |
   | Admin e-mail | leave empty for now, see [First admin](#first-admin) |

   Everything else can stay as it is. `PUID` 99 and `PGID` 100 are Unraid's
   `nobody:users`. The template contains no secrets: Tivio generates its keys
   on the first start and stores them in `/config/secrets.env`.
4. Click **Apply**. The first start takes a minute: the database is
   initialised and the migrations run. The container is ready when
   `docker exec tivio-aio tivio doctor` reports no failure.

The template sets the extra parameter `--stop-timeout 60`. When the container
stops, Postgres writes a checkpoint and shuts down cleanly. Docker's default
of 10 seconds is enough on fast hardware, but on a slow disk or a Raspberry
Pi it can kill the database mid-shutdown. The next start then replays the
write-ahead log, which works but takes longer. Keep the parameter. Unraid's
own limit also applies when the array stops: under **Settings → Disk Settings**,
keep **Shutdown time-out** at 60 seconds or more.

### Why `/mnt/cache/appdata/tivio-aio`

Use the cache or a disk path directly (`/mnt/cache/...`, `/mnt/disk1/...` or
the name of your pool), never `/mnt/user/...`. If your `appdata` lives only
on the array, use `/mnt/disk1/appdata/tivio-aio`. The folder name
`tivio-aio` is deliberate: an existing Compose checkout is often called
`tivio` and must not be mixed up with the new data folder.

### Reverse proxy

In Nginx Proxy Manager add a proxy host:

| Field | Value |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | the Unraid IP, or `tivio-aio` in a shared Docker network |
| Forward Port | `8080` (container port `80` in a shared network) |
| Websockets Support | on |
| SSL | request or select a certificate, enable Force SSL |

Tivio trusts the `X-Forwarded-For` header over two hops (your proxy and its
own Caddy) to see the client's IP for the rate limit on failed sign-ins. So
only the reverse proxy should reach the AIO HTTP port. Otherwise a client on
your LAN could call the port directly, forge its address and dodge the
limit. The clean way is a custom Docker network that contains only Nginx
Proxy Manager and Tivio, with the port not published: then no one else can
reach it. If you publish the port, firewall it so that only the proxy host
may connect.

### Without a domain

Set `TIVIO_PUBLIC_URL` (for example `http://192.168.1.10:8080`) instead of
`TIVIO_DOMAIN`. When no reverse proxy is in front, also set
`TIVIO_PROXY_HOPS=1`.

## First admin

Public sign-up is off, so the first account needs a detour, the same as in
[Accounts and profiles](/Tivio/guides/accounts-and-profiles/#the-first-admin):

1. Create your own account. Either import it from the official Nuvio cloud:

   ```sh
   docker exec -it tivio-aio tivio import-account
   ```

   or add the variable `DISABLE_SIGNUP` with the value `false` to the
   container, sign up in a Nuvio app against this server, and then remove the
   variable again.
2. Set **Admin e-mail** in the template to that address and apply. At every
   start this account becomes super admin if it is confirmed and not banned.
3. Open the web UI (`/manage`), sign in and empty the field again.

`docker exec tivio-aio tivio credentials` prints the backend address and
the publishable key for the apps, see [Connect the apps](/Tivio/guides/connect-apps/).

## HTTPS mode

Without a reverse proxy, the container can get its own certificate. It needs
the ports 80 and 443 for itself, so give it its own IP address (a custom
network or `br0` in Unraid) or use host networking when nothing else uses
these ports. Set:

| Variable | Value |
| --- | --- |
| `TIVIO_PROXY_MODE` | `bundled` |
| `TIVIO_DOMAIN` | your host name, for example `tivio.example.com` |

Publish the ports `80` and `443`, make the domain point at that address and
make the ports reachable from the internet. Caddy requests a certificate and
keeps it in `/config/caddy`. In this mode exactly one proxy (Caddy) sits in
front of Tivio; the value is set automatically.

:::caution
Host networking puts every internal service of the container (Postgres on
`5432`, Tivio on `3000`, the gateway on `8000`, `9999` and others) on the
host's loopback interface. They listen only on `127.0.0.1`, but any other
program on the host can reach them. Prefer an own IP address; use host
networking only if you accept this, and make sure none of these ports is in
use already.
:::

## Move from Compose

You can move an existing Compose installation (same secrets, same data) into
the All-in-One container. Keep the same domain, so devices stay signed in.

1. On the old server: `./tivio backup`.
2. Create the `/config` folder, for example
   `/mnt/cache/appdata/tivio-aio`, and copy into it:
   - the old `.env` as `import.env`,
   - the backup folder (`backups/tivio-…`) into `backups/`.
3. Start the container with the template and the same domain. On the first
   start it takes the secrets and settings from `import.env` and renames the
   file to `import.env.done`.
4. Restore the data:

   ```sh
   docker exec tivio-aio tivio restore tivio-20261128T091500Z-a1b2c3 --yes
   ```

5. Stop the Compose stack once everything works (`./tivio down`).

A restore only takes backups made with the same secrets. Only restore backups
you trust: the restore runs as the database superuser, and the key
fingerprint is a compatibility check, not authentication. See
[Backup and restore](/Tivio/operations/backup-restore/). The same format
works backwards, from All-in-One to Compose.

## Day-to-day

| Task | Command |
| --- | --- |
| Check health | `docker exec tivio-aio tivio doctor` (`--public` also tests the public URL) |
| Back up | `docker exec tivio-aio tivio backup`, files land in `/config/backups` |
| Restore | `docker exec tivio-aio tivio restore NAME --yes` |
| Show app credentials | `docker exec tivio-aio tivio credentials` |

Update by pulling the newer image (Unraid: **Check for updates**, then
**apply update**). Migrations run at start. Take a backup first.

Changing the domain or the public URL changes the issuer of all tokens. After
the change, every device has to sign in again.

## Settings

All settings of the [configuration page](/Tivio/reference/configuration/) can
be set as container variables with the same name, for example
`TIVIO_TIMEZONE`. The Unraid variable `TZ` is used as time zone. Settings you
prefer to keep in a file go to `/config/overrides.env` (one `KEY=value` per
line). Any name that is not a setting of the configuration page is skipped
with a warning in the log. Secrets are generated and kept in
`/config/secrets.env`. Keep a copy of `/config`, or at least of this file,
with your backups: without `TIVIO_SECRET_KEY` the stored source credentials
cannot be read.

## Limits

- Opaque `sb_…` API keys and `JWT_KEYS`/JWKS are not supported in version 1
  (as in the Compose stack).
- Studio and Realtime are not included. Realtime answers like a disabled
  service.
- One container, one instance: no clustering.
