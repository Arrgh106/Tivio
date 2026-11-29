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
   | Web port | `8080`: where your reverse proxy sends traffic |
   | Config / data | `/mnt/cache/appdata/tivio-aio` |
   | Domain | `tivio.example.com`, the host name of your reverse proxy, without `https://` |
   | Admin e-mail | leave empty for now, see [First admin](#first-admin) |

   Everything else can stay as it is. `PUID` 99 and `PGID` 100 are Unraid's
   `nobody:users`. The template contains no secrets: Tivio generates its keys
   on the first start and stores them in `/config/secrets.env`.
4. Click **Apply**. The first start takes a minute: the database is
   initialised and the migrations run. The container is ready when
   `docker exec tivio tivio doctor` reports no failure.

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
`tivio` and must not be mixed up with the new data folder. The container
itself is named `tivio` (Compose names its containers `tivio-<service>-1`).

### Reverse proxy

In Nginx Proxy Manager add a proxy host:

| Field | Value |
| --- | --- |
| Domain Names | `tivio.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | the Unraid IP, or `tivio` (the container name) in a shared Docker network |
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
   docker exec -it tivio tivio import-account
   ```

   or add the variable `DISABLE_SIGNUP` with the value `false` to the
   container, sign up in a Nuvio app against this server, and then remove the
   variable again.
2. Set **Admin e-mail** in the template to that address and apply. At every
   start this account becomes super admin if it is confirmed and not banned.
3. Open the web UI (`/manage`), sign in and empty the field again.

`docker exec tivio tivio credentials` prints the backend address and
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
Host networking puts every internal service of the container on the host's
loopback interface:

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
interfaces. Prefer an own IP address; use host networking only if you accept
this, and make sure none of these ports is in use already. `8080` and `3000`
are often taken on a host, for example by another web UI or by a Compose
installation of Tivio.
:::

## Move from Compose

You can move an existing Compose installation (same secrets, same data) into
the All-in-One container. Keep the same domain, so devices stay signed in.
The steps assume Unraid with Nginx Proxy Manager, the Compose checkout in
`/mnt/user/appdata/tivio` and the new `/config` folder in
`/mnt/cache/appdata/tivio-aio`; adjust the paths to yours.

1. **Update the Compose installation** to the current version, the same one
   as the All-in-One image. The restore checks both: a backup from an older
   launcher has no key fingerprint and is refused, and a backup with another
   number of migrations is refused too. In the Compose checkout:

   ```sh
   cd /mnt/user/appdata/tivio
   git pull --ff-only
   ./tivio pull
   ./tivio up
   ```

   `./tivio up` also removes the containers of services that no longer exist
   (Kong, Supavisor). See [Updating](/Tivio/operations/updating/).
2. **Take the final backup and stop Compose right after it**, so nothing the
   apps write later (watch progress, sync) is lost:

   ```sh
   ./tivio backup && ./tivio down
   ```

   Note the backup name the first command prints
   (`backups/tivio-20261128T091500Z-a1b2c3`). `./tivio down` also frees the
   port `8080` that the Compose gateway holds on `127.0.0.1`, which the
   template's web port would otherwise clash with. The Compose data stays in
   the checkout as a fallback.
3. **Prepare `/config`** before the first start of the container, so the
   container takes over the files and their owner:

   ```sh
   mkdir -p /mnt/cache/appdata/tivio-aio/backups
   cp /mnt/user/appdata/tivio/.env /mnt/cache/appdata/tivio-aio/import.env
   cp -a /mnt/user/appdata/tivio/backups/tivio-20261128T091500Z-a1b2c3        /mnt/cache/appdata/tivio-aio/backups/
   ```

   `import.env` must be a regular file, not a link.
4. **Start the container** as in [Install on Unraid](#install-on-unraid), with
   the same domain as before (`grep '^TIVIO_DOMAIN=' .env` in the Compose
   checkout shows it). On the first start it takes the secrets and settings
   from `import.env` and renames the file to `import.env.done`. Wait until
   `docker exec tivio tivio doctor` reports no failure.
5. **Restore the data:**

   ```sh
   docker exec tivio tivio restore tivio-20261128T091500Z-a1b2c3 --yes
   ```

6. **Switch the reverse proxy.** In Nginx Proxy Manager, edit the proxy host
   of the domain: Forward Hostname / IP is the Unraid IP and Forward Port is
   `8080` (instead of `tivio-gateway` and `80`). If Nginx Proxy Manager and
   the container `tivio` share a custom Docker network, use `tivio` and port `80`.
   Keep Websockets Support and the certificate as they are. See
   [Reverse proxy](#reverse-proxy) for who should reach the port.
7. **Check it:**

   ```sh
   docker exec tivio tivio doctor --public
   ```

   Then sign in to `/manage` and open a Nuvio app: it should still be signed
   in and show its profiles and progress.
8. **Remove Compose** once everything has worked for a while. Its containers
   are already gone; delete the checkout `/mnt/user/appdata/tivio` (keep the
   backup) and, if nothing else uses it, the network:
   `docker network rm tivio-proxy`.

If something goes wrong before step 8, stop the container and start Compose
again with `./tivio up` in the checkout: its data is as it was at the backup.
Data written in the meantime is only in the container; to take it back, make a
backup there (`docker exec tivio tivio backup`) and restore it into
Compose.

A restore only takes backups made with the same secrets. Only restore backups
you trust: the restore runs as the database superuser, and the key
fingerprint is a compatibility check, not authentication. See
[Backup and restore](/Tivio/operations/backup-restore/). The same format
works backwards, from All-in-One to Compose.

## Day-to-day

| Task | Command |
| --- | --- |
| Check health | `docker exec tivio tivio doctor` (`--public` also tests the public URL) |
| Back up | `docker exec tivio tivio backup`, files land in `/config/backups` |
| Restore | `docker exec tivio tivio restore NAME --yes` |
| Show app credentials | `docker exec tivio tivio credentials` |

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

## Owners in `/config`

The container sets the owners in `/config` on every start:

| Folder | Owner (uid:gid) |
| --- | --- |
| `/config`, `backups`, `exports`, the `.env` files | `PUID:PGID` (99:100 on Unraid) |
| `postgres` | 100:101 |
| `storage` | 9103:9103 |
| `caddy` | 9106:9106 |
| `cache` | 9105:9105 |

The container takes a service folder (`postgres`, `storage`, `caddy`,
`cache`) only in two cases: the folder already belongs to that service, or it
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
```

Then start the container again. To move `/config` to another host, copy it
as root and keep the owners (`cp -a`, `rsync -a` or `tar` as root), or run
these commands after copying. If you copied nothing and do not know where the
folder came from, do not run the command. Move the folder away and look at it
first.

## Limits

- Opaque `sb_…` API keys and `JWT_KEYS`/JWKS are not supported in version 1
  (as in the Compose stack).
- Studio and Realtime are not included. Realtime answers like a disabled
  service.
- One container, one instance: no clustering.
