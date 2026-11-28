---
title: Quick start
description: Install Tivio with Docker Compose, create the first admin and connect the apps.
---

This page gets a new Tivio server running with HTTPS through the bundled
Caddy. If another reverse proxy already uses ports 80 and 443, read
[Behind an existing reverse proxy](/Tivio/install/external-proxy/) first.

## Requirements

- A 64-bit Linux server (`amd64` or `arm64`)
- Docker Engine with Docker Compose 2.23 or newer
- Git, OpenSSL and curl
- A domain or subdomain that points at the server (an `A` or `AAAA` record)
- Ports `80` and `443` reachable from the internet, for Caddy and its
  certificate

## Install

```sh
git clone https://github.com/Arrgh106/Tivio
cd Tivio
./tivio setup --domain tivio.example.com
./tivio up
./tivio credentials
```

- `./tivio setup` generates the secrets, writes `.env` and configures the
  domain. Enter the hostname without `https://`.
- `./tivio up` starts the stack, applies the database migrations, seeds the
  built-in assets and runs health checks. Caddy obtains the HTTPS
  certificate.
- `./tivio credentials` prints the web UI address, the Backend URL and the
  publishable key.

Without `--domain`, Tivio runs in local mode at `http://localhost:3000`. See
[Docker Compose](/Tivio/install/docker-compose/#local-mode).

## Create the first admin

Public sign-up is off, so the first account needs one extra step:

1. Create your account once. If you have a Nuvio Cloud account, import it
   with `./tivio import-account`. Otherwise set
   `DISABLE_SIGNUP=false` in `.env`, run `./tivio up`, sign up in a Nuvio app
   against this server, then set `DISABLE_SIGNUP=true` again and run
   `./tivio up`.
2. Set `TIVIO_BOOTSTRAP_ADMIN_EMAIL=<your address>` in `.env` and run
   `./tivio up`. At every start Tivio makes this account an admin if exactly
   one confirmed, not banned account has that address.
3. Open `https://tivio.example.com/manage` and sign in. You can empty
   `TIVIO_BOOTSTRAP_ADMIN_EMAIL` again afterwards.

All further accounts are created in the web UI with invitation links. See
[Accounts and profiles](/Tivio/guides/accounts-and-profiles/).

## Next steps

1. [Add your sources](/Tivio/guides/sources/) and assign them to profiles.
2. [Connect the apps](/Tivio/guides/connect-apps/) to your server.
3. [Take a backup](/Tivio/operations/backup-restore/) and keep `.env` safe.

Run `./tivio doctor` at any time to check the deployment.
