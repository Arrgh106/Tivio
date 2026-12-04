<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/tivio-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/tivio-logo-light.svg">
    <img alt="Tivio" src=".github/assets/tivio-logo-light.svg" width="260">
  </picture>
</p>

<p align="center">
  <strong>Self-hosted backend for the Nuvio apps – for your family, your friends, or anyone you share your media with.</strong>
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

Tivio runs the backend for the Nuvio apps on your own server. You invite the
people you share with, each of them gets an account with profiles, and every
profile sees exactly the Jellyfin, Plex and IPTV sources chosen for it. The
apps pick up those sources by themselves, so there is nothing to set up on
the TV or the phone.

## Features

- **Accounts and profiles.** Each account has up to 6 profiles, managed in the
  web UI at `/manage`.
- **Sources with accesses.** Add Jellyfin, Plex and Xtream IPTV servers. Each
  source has a pool of accesses (a Jellyfin user, a Plex token or an Xtream
  login each), and you tick the profiles that use them. Nothing is
  preselected, so kids' profiles only get what you choose for them.
- **Submit and grant.** Account owners can submit a source to Root. Root
  accepts or rejects it and grants single accesses to other accounts.
  Accounts never see each other: an owner only sees whether an access is
  free, theirs or granted to someone else.
- **Root administers, accounts watch.** One Root account, set up on the first
  visit with a code from the container log, administers the server: it
  creates and bans accounts with invite and reset links, adds the servers of
  your home network as Root sources and grants their accesses, manages every
  account's profiles, sources and grants, and has an audit log. Root has no
  profiles and cannot sign in to the apps; accounts have no administration
  rights. The apps' private sync data stays out of reach.
- **App sync data.** Add-ons, watch progress, library, collections,
  watched items, TV and mobile settings and devices stay on your server.
- **A managed add-on per profile.** Tivio installs a Stremio-protocol add-on
  into each profile. It resolves titles by IMDb or TMDB id to direct stream
  URLs on your own servers.
- **Home network playback.** Devices of your own household play Root
  sources directly in the home network at home and via the public address
  elsewhere, decided on every play; see
  [Home network playback](https://arrgh106.github.io/Tivio/guides/home-network/).
- **Requests to Radarr and Sonarr.** Profiles that Root allows can request a
  missing movie or season right from the apps. Tivio adds it to Radarr or
  Sonarr, shows the progress and the title appears as a normal stream when it
  is ready; see
  [Requests](https://arrgh106.github.io/Tivio/guides/requests/).
- **No debrid, torrents or usenet.** Streams go straight from your media
  server to the app, not through Tivio.

## Quick start

Tivio is one container. You need a 64-bit Linux host with Docker (Unraid
works), a reverse proxy with HTTPS such as Nginx Proxy Manager, and a domain
that points at it. On Unraid, add the template
[`unraid/tivio-aio.xml`](unraid/tivio-aio.xml), see the
[Unraid guide](https://arrgh106.github.io/Tivio/install/unraid/). On any other
Docker host:

```sh
docker run -d --name tivio --restart unless-stopped --stop-timeout 60 \
  -p 8080:80 -v /srv/tivio:/config \
  -e TIVIO_DOMAIN=tivio.example.com -e PUID=1000 -e PGID=1000 \
  ghcr.io/arrgh106/tivio:latest
```

Point the proxy at `http://<host IP>:8080` and keep that port closed to
everyone but the proxy. Then:

```sh
docker exec tivio tivio doctor --public
docker exec tivio tivio setup-code   # the setup code, also in docker logs tivio
docker exec tivio tivio credentials  # backend URL and publishable key for the apps
# then open https://tivio.example.com/manage
```

The first visit leads to the setup page: enter the code and choose the user
name and password of the **Root** account (use a long random password, for
example from a password manager). Root signs in with its user name from then
on; a forgotten Root password is reset with
`docker exec -it tivio tivio root-password`. As Root, create the accounts and
add your sources, see
[Administration](https://arrgh106.github.io/Tivio/guides/administration/), then
[connect the apps](https://arrgh106.github.io/Tivio/guides/connect-apps/).
Updating an older installation also leads to the setup page, and the former
admin account becomes an ordinary account. Its sources that use an internal
address, or a host name that resolves into the home network, stop delivering
streams right after the update, until Root creates them again as Root
sources; see
[Upgrading](https://arrgh106.github.io/Tivio/guides/administration/#upgrading-from-an-older-version).

## How it works

```mermaid
flowchart LR
    apps["Nuvio apps"] --> caddy["Caddy (HTTPS)"]
    browser["Browser"] --> caddy
    caddy -->|"API routes"| gateway["API gateway (Caddy)"]
    gateway --> gotrue["GoTrue"]
    gateway --> rest["PostgREST"]
    gateway --> fn["Edge Functions"]
    gateway --> storage["Storage"]
    gotrue --> db[("Postgres 17")]
    rest --> db
    storage --> db
    caddy -->|"/manage, /addon"| tivio["Tivio"]
    tivio --> db
    tivio -->|"sync data"| gateway
    tivio -.->|"resolve titles"| media["Jellyfin / Plex / IPTV"]
    apps ==>|"direct streams"| media
```

The backend is a Supabase stack: GoTrue, PostgREST, Storage, Edge Functions
and Postgres 17 behind an API gateway (Caddy, service `gateway`) and the edge
Caddy. Tivio is one Rust service ([`services/tivio`](services/tivio)) next
to them. The image `ghcr.io/arrgh106/tivio` runs all of it in one container.
Tivio serves the web UI and the add-on and keeps its own data in Postgres.
When an app asks for a stream, the add-on looks the title up on your servers
and returns a direct URL. The video never passes through Tivio.

## Documentation

The full documentation is at
**[arrgh106.github.io/Tivio](https://arrgh106.github.io/Tivio/)**. It covers
installation (Unraid, any Docker host, existing reverse proxy), accounts,
sources, submitting and granting, connecting the apps, backups, updates,
configuration and security.

See also [SECURITY.md](SECURITY.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## Attribution

This product uses the TMDB API but is not endorsed or certified by TMDB.

The Integrations page (Root) and the Tracking page show the logos of Trakt, MDBList (from Simple Icons),
Anime Skip and IntroDB to identify these integrations; their origin and
terms are listed in [NOTICE](NOTICE).

## Credits & license

Tivio is based on [NuvioMedia/self-host](https://github.com/NuvioMedia/self-host)
and works with the Nuvio apps. It is licensed under the Apache License 2.0.
See [LICENSE](LICENSE), and [NOTICE](NOTICE) for the upstream copyright and
attributions.

Tivio is an independent project and is not affiliated with or endorsed by Nuvio.
