---
title: Quick start
description: Start the Tivio container behind your reverse proxy, set up Root and connect the apps.
---

This page gets a new Tivio server running behind a reverse proxy that
provides HTTPS, such as Nginx Proxy Manager. Without a proxy, see
[HTTPS mode](/Tivio/install/all-in-one/#https-mode).

## Requirements

- A 64-bit Linux server with Docker (`amd64` or `arm64`), for example Unraid
- A reverse proxy with HTTPS and a domain or subdomain that points at it
- An empty folder for `/config` on a local disk

## Install

**On Unraid**, add the container with the template, see
[Unraid](/Tivio/install/unraid/).

**On any other Docker host**:

```sh
mkdir -p /srv/tivio
docker run -d --name tivio \
  --restart unless-stopped \
  --stop-timeout 60 \
  -p 127.0.0.1:8080:80 \
  -v /srv/tivio:/config \
  -e TIVIO_DOMAIN=tivio.example.com \
  -e PUID=$(id -u) -e PGID=$(id -g) \
  ghcr.io/arrgh106/tivio:latest
```

Enter the domain without `https://`. The same as a `compose.yml` and with a
proxy in Docker: [Docker container](/Tivio/install/all-in-one/#start-the-container).

Then point your reverse proxy at the container's port
([Behind a reverse proxy](/Tivio/install/external-proxy/)) and check the
installation:

```sh
docker exec tivio tivio doctor --public
docker exec tivio tivio credentials
```

`credentials` prints the web UI address, the Backend URL and the publishable
key.

## Set up Root

The server is administered by **Root**, an account of its own for the web UI
only. You create it on the first visit:

1. Find the setup code in the container log: on Unraid the log icon of the
   container, elsewhere `docker logs tivio`. Or print just the code:

   ```sh
   docker exec tivio tivio setup-code
   ```

2. Open `https://tivio.example.com/manage`. Every page leads to the setup
   page until Root exists. Enter the code, a user name (for example `root`)
   and a long random password, for example from a password manager.
3. You are signed in as Root and see the administration.

From then on Root signs in on the normal sign-in page with its user name.
A forgotten Root password is reset with
`docker exec -it tivio tivio root-password`. See
[Administration](/Tivio/guides/administration/#first-setup).

As Root, create the accounts (yours too, if you want to watch) with
invitation links, and add your home servers as Root sources. See
[Accounts and profiles](/Tivio/guides/accounts-and-profiles/) and
[Root sources](/Tivio/guides/administration/#root-sources).

## Next steps

1. [Add your sources](/Tivio/guides/administration/#root-sources), grant
   their accesses and assign them to profiles.
2. [Connect the apps](/Tivio/guides/connect-apps/) to your server.
3. [Take a backup](/Tivio/operations/backup-restore/) and keep
   `/config/secrets.env` safe.

Run `docker exec tivio tivio doctor` at any time to check the installation.
