<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/tivio-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/tivio-logo-light.svg">
    <img alt="Tivio" src=".github/assets/tivio-logo-light.svg" width="260">
  </picture>
</p>

<p align="center">
  <strong>Self-hosted household backend for the Nuvio apps – your own Jellyfin, Plex and IPTV, managed in one place.</strong>
</p>

<p align="center">
  <a href="https://github.com/Arrgh106/Tivio/actions/workflows/validate.yml"><img alt="CI" src="https://github.com/Arrgh106/Tivio/actions/workflows/validate.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue"></a>
  <a href="https://github.com/Arrgh106/Tivio/pkgs/container/tivio"><img alt="Image: ghcr.io/arrgh106/tivio" src="https://img.shields.io/badge/image-ghcr.io%2Farrgh106%2Ftivio-2496ED?logo=docker&amp;logoColor=white"></a>
  <a href="https://arrgh106.github.io/Tivio/"><img alt="Docs" src="https://img.shields.io/badge/docs-arrgh106.github.io%2FTivio-0A7EA4"></a>
</p>

<p align="center">
  <strong>English</strong> · <a href="README.de.md">Deutsch</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/screenshots/overview-desktop-dark.png">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/screenshots/overview-desktop-light.png">
    <img alt="Tivio overview on desktop" src=".github/assets/screenshots/overview-desktop-light.png" width="640">
  </picture>
  &nbsp;
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/screenshots/overview-mobile-dark.png">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/screenshots/overview-mobile-light.png">
    <img alt="Tivio overview on a phone" src=".github/assets/screenshots/overview-mobile-light.png" width="180">
  </picture>
</p>

Tivio runs the backend for the Nuvio apps on your own server. Your household
gets accounts and profiles, and you decide which of your media servers each
profile sees. The apps pick up those sources by themselves, so there is
nothing to set up on the TV or the phone.

## Features

- **Accounts and profiles.** Each account has up to 6 profiles, managed in the
  web UI at `/manage`.
- **Your own sources.** Add Jellyfin, Plex and Xtream IPTV servers and assign
  them per profile, with a separate Jellyfin user or Plex token per profile.
- **Offers to other accounts.** Offer a source to another account, each offer
  with its own restricted credential. The recipient assigns it to its
  profiles.
- **Administration.** A super-admin manages accounts with invite and reset
  links, bans accounts, grants admin rights, sees all sources and has an
  audit log.
- **App sync data.** Add-ons, plugins, watch progress, library, collections,
  watched items, TV and mobile settings and devices stay on your server.
- **A managed add-on per profile.** Tivio installs a Stremio-protocol add-on
  into each profile. It resolves titles by IMDb or TMDB id to direct stream
  URLs on your own servers.
- **No debrid, torrents or usenet.** Streams go straight from your media
  server to the app, not through Tivio.

## Quick start

You need a 64-bit Linux server with Docker Compose v2, Git, OpenSSL and curl,
and a domain that points at the server.

```sh
git clone https://github.com/Arrgh106/Tivio
cd Tivio
./tivio setup --domain tivio.example.com
./tivio up
./tivio credentials
# then open https://tivio.example.com/manage
```

Without `--domain`, Tivio runs in local mode at `http://localhost:3000`.
If Nginx Proxy Manager, Traefik or another HTTPS proxy already uses ports 80
and 443, run `./tivio setup --domain tivio.example.com --proxy external` and
point the proxy at `http://127.0.0.1:8080`. `./tivio doctor` checks the
deployment.

## How it works

```mermaid
flowchart LR
    apps["Nuvio apps"] --> caddy["Caddy (HTTPS)"]
    browser["Browser"] --> caddy
    caddy -->|"API routes"| kong["Kong"]
    kong --> gotrue["GoTrue"]
    kong --> rest["PostgREST"]
    kong --> fn["Edge Functions"]
    kong --> storage["Storage"]
    gotrue --> db[("Postgres 17")]
    rest --> db
    storage --> db
    caddy -->|"/manage, /addon"| tivio["Tivio"]
    tivio --> db
    tivio -->|"sync data"| kong
    tivio -.->|"resolve titles"| media["Jellyfin / Plex / IPTV"]
    apps ==>|"direct streams"| media
```

The backend is a Supabase stack: Kong, GoTrue, PostgREST, Storage, Edge
Functions and Postgres 17 behind Caddy. Tivio is one Rust service
([`services/tivio`](services/tivio), image `ghcr.io/arrgh106/tivio`) next to
them. It serves the web UI and the add-on and keeps its own data in Postgres.
When an app asks for a stream, the add-on looks the title up on your servers
and returns a direct URL. The video never passes through Tivio.

## Upgrading from Nuvio self-host

Take a backup with `./nuvio backup`, then update the checkout and run
`./tivio up` (`./nuvio` keeps working as a forwarder). The `NUVIO_*` settings
are migrated automatically, and a backup of `.env` is kept. Volumes and the
proxy network keep their old names, so your data and the connection to your
reverse proxy stay as they are. Details:
[Upgrade from Nuvio self-host](https://arrgh106.github.io/Tivio/upgrade-from-nuvio/).

## Documentation

The full documentation is at
**[arrgh106.github.io/Tivio](https://arrgh106.github.io/Tivio/)**. It covers
installation (Docker Compose, existing reverse proxy, Unraid), accounts,
sources, offers, connecting the apps, backups, updates, configuration and
security.

See also [SECURITY.md](SECURITY.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## Credits & license

Tivio is based on [NuvioMedia/self-host](https://github.com/NuvioMedia/self-host)
and works with the Nuvio apps. It is licensed under the Apache License 2.0.
See [LICENSE](LICENSE), and [NOTICE](NOTICE) for the upstream copyright and
attributions.

Tivio is an independent project and is not affiliated with or endorsed by Nuvio.
