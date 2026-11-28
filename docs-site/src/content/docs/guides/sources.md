---
title: Sources
description: Add Jellyfin, Plex and Xtream servers, give each profile its own access, and understand internal addresses.
---

A **source** is one of your media servers. Tivio supports **Jellyfin**,
**Plex** and **Xtream** (IPTV VOD movies and series). You add sources under
**Sources → Add source** and assign them to profiles. Assignments apply in the
apps right away.

## Addresses

Each source has two addresses:

- **Public address.** The devices get this address in the stream URLs, for
  example `https://jellyfin.example.com`. It must be reachable from wherever
  the apps play.
- **Internal address (optional).** Only the Tivio server uses it for its own
  lookups, for example `http://192.168.1.10:8096`. If it is empty, Tivio uses
  the public address.

### Which addresses Tivio may reach

Tivio fetches data from the servers you configure. So that an account cannot
use it to probe your network:

- Sources of **non-admin** accounts may only reach **public** addresses. This
  is checked after DNS resolution. Private, loopback and link-local addresses
  are refused, and redirects are not followed. The connection test then says
  “Address not allowed”.
- Only **admins** can set an internal address, and only sources owned by an
  admin may reach private (LAN) addresses.

Admin-owned sources can always use LAN addresses, so an admin who adds the
household's servers does not need anything else.

#### Lifting the restriction for all accounts

The Tivio service also reads `TIVIO_ALLOW_PRIVATE_SOURCES=true`, which lets the
sources of **every** account reach private addresses. It exists for tests and
local development. With it, any account can make your server send requests
into your local network.

It is deliberately **not** an `.env` setting: `compose.yml` does not pass it to
the container, so a line in `.env` has no effect. To set it anyway, create
`compose.override.yml` next to `compose.yml`:

```yaml title="compose.override.yml"
services:
  tivio:
    environment:
      TIVIO_ALLOW_PRIVATE_SOURCES: "true"
```

Docker Compose does not load this file by itself, because `.env` sets
`COMPOSE_FILE`. Append it there, separated by a colon, for example in local
mode:

```sh
COMPOSE_FILE=compose.yml:compose.local.yml:compose.override.yml
```

Keep the files that are already listed (`compose.production.yml` with bundled
Caddy, `compose.external-proxy.yml` with an external proxy) and add
`compose.override.yml` at the end. Then run `./tivio up`. `./tivio setup` and
`./tivio set-domain` rewrite `COMPOSE_FILE`, so append the file again after
running them. To undo it, remove the file from `COMPOSE_FILE` and run
`./tivio up`.

## Access per profile

Each profile gets its own restricted access to a source. The owner's admin
credentials never leave the server.

| Type | Access |
| --- | --- |
| Jellyfin | One Jellyfin user per profile |
| Plex | One Plex token per profile |
| Xtream | One login for all profiles, optionally one per profile |

On the source page, each profile shows its state, for example
“Assigned · own access” or “Assigned · no access, no streams”. Use
**Change access** to set it.

### Jellyfin

A Jellyfin source needs an **admin API key**. Tivio only uses it to list the
Jellyfin users, so you can pick one per profile. The key never leaves the
server.

For each profile, choose a Jellyfin user and enter that user's password once.
Tivio signs in with it, keeps only the access token, and does not store the
password. Give each profile a Jellyfin user that only sees the libraries it
should see.

### Plex

Plex tokens are set per profile once the source exists. Use the token of a
**restricted** Plex user: a Plex Home member, or a friend with shared
libraries.

If you enter the server owner's token, Tivio warns you: a profile with it has
full access to all libraries and settings of the Plex server. You have to
enter the token again and confirm to save it anyway.

### Xtream

An Xtream source has one provider login that applies to all profiles that have
no login of their own. You can give a profile a separate login under
**Change access**.

## Test the connection

**Test connection** on the source page checks the address and the stored
credentials. Typical answers:

| Message | Meaning |
| --- | --- |
| Connected | Address and credentials work |
| Server not reachable | Check the address and the network |
| Login rejected | Check the credentials |
| Unexpected response from the server | Check the address and the type |
| Address not allowed | Only public addresses are permitted for this source (see above) |

## How streams appear in the apps

Every profile with at least one source gets the managed **Tivio** add-on. The
apps list its streams under the name “Tivio”, with the source name, the
resolution, HDR or Dolby Vision, and the audio languages, for example:

```text
Jellyfin · 1080p · DE
Plex · 2160p HDR · DE, EN
```

The add-on is hidden from the add-on list in the web UI, because Tivio manages
it automatically. In the apps you can reorder or disable it, but sync does not
delete it.

The apps ask for titles by IMDb or TMDB id. Set `TMDB_API_KEY` (a TMDB v3 API
key) so that Tivio can map IMDb ids to TMDB ids. Without it, titles requested
by IMDb id are only found in sources that know that IMDb id themselves.

### When new titles show up

Tivio keeps an index of each source's library to answer requests quickly:

- **Jellyfin and Plex:** the index is refreshed every 15 minutes. A title you
  just added appears in the apps after at most 15 minutes.
- **Xtream:** the catalogue is loaded on first access and refreshed every
  6 hours in the background.

## Edit and delete

Changes to a source apply right away to every profile it is assigned to.
Deleting a source removes it with all assignments and offers, also from the
profiles of accounts you offered it to.

To share a source with another account, see [Offers](/Tivio/guides/offers/).
