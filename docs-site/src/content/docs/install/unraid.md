---
title: Unraid
description: Install Tivio on Unraid with the template, behind Nginx Proxy Manager.
---

On Unraid, Tivio is one container, set up through the Docker page like any
other app. The image `ghcr.io/arrgh106/tivio` holds the whole backend:
database, authentication, API gateway, storage, edge functions and the web
UI. See [Docker container](/Tivio/install/all-in-one/) for what runs inside
and for everything that is the same on every host.

## Install with the template

1. Open the **Docker** tab and click **Add Container**.
2. In **Template**, choose **tivio** once Tivio is listed in Community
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
   | Name | `tivio` (keep it: the commands in this documentation use it) |
   | Network Type | `bridge` |
   | Web port | a free host port, for example `8080`, or `8088` if `8080` is taken; the container port is `80` |
   | Config / data | `/mnt/cache/appdata/tivio-aio` |
   | Domain | `tivio.example.com`, the host name of your reverse proxy, without `https://` |

   Everything else can stay as it is. `PUID` 99 and `PGID` 100 are Unraid's
   `nobody:users`. The template contains no secrets: Tivio generates its keys
   on the first start and stores them in `/config/secrets.env`.
4. Click **Apply**. The first start takes a minute: the database is
   initialised and the migrations run. The container is ready when
   `docker exec tivio tivio doctor` reports no failure.
5. Click the container's log icon on the Docker page and look for the line
   with `TIVIO EINRICHTUNGSCODE`: that is the **setup code** for the Root
   account (or run `docker exec tivio tivio setup-code`). Open the web UI
   through your domain (below) and set up Root with it, see
   [Set up Root](/Tivio/install/all-in-one/#set-up-root).

### Open the web UI through your domain

Open the web UI at your public HTTPS address, for example
`https://tivio.example.com/manage` (`docker exec tivio tivio credentials`
prints it). Signing in only works there: Tivio accepts the sign-in form only
from its own public address (`TIVIO_PUBLIC_URL`, derived from the domain).
Opened through `http://<Unraid IP>:8080/manage`, the page loads, but signing
in fails with “This request did not come from this page” (German interface:
“Die Anfrage kam nicht von dieser Seite”). The web port is only for the
reverse proxy.

The **WebUI** link on the Docker page points to `http://[IP]:[PORT:80]/manage`
by default, because an Unraid template cannot build the link from the domain
variable. Change it once: switch the container's edit page to
**Advanced View** and set **WebUI** to `https://tivio.example.com/manage`.

The template sets the extra parameter `--stop-timeout 60`. When the container
stops, Postgres writes a checkpoint and shuts down cleanly. Docker's default
of 10 seconds is enough on fast hardware, but on a slow disk it can kill the
database mid-shutdown. The next start then replays the write-ahead log, which
works but takes longer. Keep the parameter. Unraid's own limit also applies
when the array stops: under **Settings → Disk Settings**, keep
**Shutdown time-out** at 60 seconds or more.

### The `/config` path

Use the cache or a disk path directly (`/mnt/cache/...`, `/mnt/disk1/...` or
the name of your pool), never `/mnt/user/...`. That path goes through the
FUSE layer, which is slow and can break the database's file locking. If your
`appdata` lives only on the array, use `/mnt/disk1/appdata/tivio-aio`. The
folder name is only the template's default; any new, empty folder works.

## Nginx Proxy Manager

The recommended setup: the container stays in `bridge` with its web port
published, and Nginx Proxy Manager forwards to the Unraid IP and that port.
Add a proxy host:

| Field | Value |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | the Unraid IP, for example `192.168.1.10` |
| Forward Port | the web port of the template, for example `8080` |
| Websockets Support | on |
| SSL | request or select a certificate, enable Force SSL |

:::caution[Only the proxy should reach the port]
Tivio limits failed sign-ins per client IP and reads that IP from
`X-Forwarded-For`, trusting two hops (your proxy and Tivio's own Caddy). A
device that calls the web port directly can put any address into that
header and dodge the limit. Never forward the web port to the internet. Keep
it reachable only from the proxy, or at least only from your LAN, for example
with a firewall rule or a VLAN that guests cannot reach.
:::

### Alternative: a custom Docker network

To close the port completely, put Nginx Proxy Manager and Tivio into a
custom Docker network of their own (for example
`docker network create tivio-net`, then choose it as **Network Type** in both
templates) and remove the web port from the Tivio template. Nginx Proxy
Manager then forwards to `tivio`, port `80`, and nothing else on the LAN can
reach Tivio's HTTP port. Without a published port, the WebUI link on the
Docker page does not work; open the web UI through your domain.

## After a reboot

Unraid starts the container with the array when **Autostart** is on for it.
Run `docker exec tivio tivio doctor` after a reboot to check that everything
is healthy.

## Updates and backups

Update from the Docker page: **Check for Updates**, then **apply update**.
Take a backup first (`docker exec tivio tivio backup`). See
[Updating](/Tivio/operations/updating/) and
[Backup and restore](/Tivio/operations/backup-restore/).

## Next steps

- [Set up Root](/Tivio/install/all-in-one/#set-up-root), then create the
  accounts and [Root sources](/Tivio/guides/administration/#root-sources).
- [Connect the apps](/Tivio/guides/connect-apps/).
- Adjust [the settings](/Tivio/reference/configuration/) if needed.
