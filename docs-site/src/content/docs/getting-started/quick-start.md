---
title: Quick start
description: Start the Tivio container behind your reverse proxy, create the first admin and connect the apps.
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

## Create the first admin

Public sign-up is off, so the first account needs one extra step:

1. Create your account once. If you have a Nuvio Cloud account, import it
   with `docker exec -it tivio tivio import-account`. Otherwise set the
   container variable `DISABLE_SIGNUP=false`, sign up in a Nuvio app against
   this server, then remove the variable again.
2. Set the container variable `TIVIO_BOOTSTRAP_ADMIN_EMAIL=<your address>`
   and recreate the container. At every start Tivio makes this account a
   super admin if exactly one confirmed, not banned account has that address.
3. Open `https://tivio.example.com/manage` and sign in. You can empty
   `TIVIO_BOOTSTRAP_ADMIN_EMAIL` again afterwards.

All further accounts are created in the web UI with invitation links. See
[Accounts and profiles](/Tivio/guides/accounts-and-profiles/).

## Next steps

1. [Add your sources](/Tivio/guides/sources/) and assign them to profiles.
2. [Connect the apps](/Tivio/guides/connect-apps/) to your server.
3. [Take a backup](/Tivio/operations/backup-restore/) and keep
   `/config/secrets.env` safe.

Run `docker exec tivio tivio doctor` at any time to check the installation.
