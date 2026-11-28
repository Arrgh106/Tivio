---
title: Sources
description: Add Jellyfin, Plex and Xtream servers, manage their accesses, assign them to profiles, and understand internal addresses.
---

A **source** is one of your media servers. Tivio supports **Jellyfin**,
**Plex** and **Xtream** (IPTV VOD movies and series). You add sources under
**Sources → Add source**, add one or more accesses to each, and assign them
to your profiles.

The **Sources** page lists your own sources with their status, address,
accesses and profiles, and below them the **Sources granted to you** by the
admin. Of those you see the name, the type and your accesses, but neither the
address nor the credentials.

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

Admin-owned sources can always use LAN addresses, so an admin who adds their
own servers does not need anything else. This also holds for sources the
admin creates for another account. A source of a non-admin account stays
limited to public addresses even after the admin accepts it.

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

## Accesses

A source has a pool of **accesses**. Each access is a login of its own on the
server, with a label such as “Niklas” or “guest2” that is unique within the
source. Its content is stored encrypted and never shown again; you can only
replace it.

| Type | One access is |
| --- | --- |
| Jellyfin | A Jellyfin user (Tivio keeps the access token, not the password) |
| Plex | A Plex token, best of a restricted user |
| Xtream | The provider's username and password |

On the source page, under **Accesses**, click **Add access**. Each access
shows its state:

| State | Meaning |
| --- | --- |
| Free | Nobody uses it yet |
| Granted to you | You can choose it for your own profiles |
| Granted to someone else | The admin granted it to another account. You never see which one |

**Grant to me** takes a free access for your own account, **Take back** frees
it again (profiles that use it lose the source). **Replace** overwrites the
stored login, assignments stay. **Delete** removes the access with its grant
and all assignments, also at other accounts: it is your server.

### Jellyfin

Choose a Jellyfin user and enter that user's password once. Tivio signs in
with it, keeps only the access token, and does not store the password. Give
each access a Jellyfin user that only sees the libraries it should see.

The **admin API key** of a Jellyfin source is optional. Tivio only uses it to
list the Jellyfin users when you add an access, and it never leaves the
server. Without it, you type the username yourself.

### Plex

Use the token of a **restricted** Plex user: a Plex Home member, or a friend
with shared libraries.

If you enter the server owner's token, Tivio warns you: whoever uses that
access has full access to all libraries and settings of the Plex server. You
have to enter the token again and confirm to save it anyway.

### Xtream

Each access is one provider login. Tivio checks it before it is saved. If the
provider allows several connections, you can add one access per profile or
use one access for several profiles of your account.

## Assign profiles

Under **Profiles** on the source page, choose for each profile one of the
accesses granted to you, then click **Assign**. **Nothing is preselected**: a
source only reaches a profile you tick yourself, so a kids' profile never
gets a source by accident. One access may serve several profiles of your
account; a profile uses at most one access per source. **Switch** changes the
access, **Remove** takes the source away from the profile.

Assignments apply in the apps right away.

## Status

Every source has a status, shown on its page:

| Status | Meaning |
| --- | --- |
| Private | Only you use it |
| Submitted | Waiting for the admin's decision |
| Accepted | The admin may grant its accesses to other accounts |
| Rejected | The admin said no. You keep using it and can submit it again |

Your own grants and assignments keep working in every status. Sources of an
admin are always accepted. To share a source with other accounts, see
[Sharing sources: submit and grant](/Tivio/guides/sharing/).

## Test the connection

**Test connection** on the source page checks the address and, for Jellyfin,
the admin API key. Logins are checked when you add an access. Typical
answers:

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
Renaming keeps the status. If you change the address or the admin API key of
an **accepted** source, it goes back to **submitted**: the admin has to look
at it again, and grants to other accounts go with their assignments.

Deleting a source removes it with all its accesses, grants and assignments,
also from the profiles of other accounts that had an access granted.
