---
title: Sources
description: Add Jellyfin, Plex and Xtream servers and the Mediathek of the public broadcasters, manage their accesses, assign them to profiles, and understand internal addresses.
---

A **source** is one of your media servers. Tivio supports **Jellyfin**,
**Plex**, **Xtream** (IPTV VOD movies and series) and the **Mediathek** of
the public broadcasters. You add sources under
**Sources → Add source**, add one or more accesses to each, and assign them
to your profiles.

The **Sources** page lists your own sources with their status, address,
accesses and profiles, and below them the **Sources granted to you** by
Root. Of those you see the name, the type and your accesses, but neither the
address nor the credentials.

## Addresses

Each source has two addresses:

- **Public address.** The devices get this address in the stream URLs, for
  example `https://jellyfin.example.com`. It must be reachable from wherever
  the apps play.
- **Internal address (optional, under “Advanced”).** Only the Tivio server
  uses it for its own lookups, for example `http://jellyfin:8096`. If it is
  empty, Tivio uses the home network address (Root sources only, see
  [Home network playback](/Tivio/guides/home-network/)), else the public
  address.

### Which addresses Tivio may reach

Tivio fetches data from the servers you configure. So that an account cannot
use it to probe your network:

- Sources of **accounts** may only reach **public** addresses. This
  is checked after DNS resolution. Private, loopback and link-local addresses
  are refused, and redirects are not followed. The connection test then says
  “Address not allowed”.
- Only **Root sources** may have an internal address and reach private (LAN)
  addresses.

So Root adds the servers of your home network as its own sources (see
[Root sources](/Tivio/guides/administration/#root-sources)) and needs
nothing else. A source of an account stays limited to public addresses even
after Root accepts it, also when Root created it for that account.

#### No switch for all accounts

The Tivio program also knows a switch, `TIVIO_ALLOW_PRIVATE_SOURCES=true`,
that lets the sources of **every** account reach private addresses. It exists
for tests and local development only: with it, any account could make your
server send requests into your local network. The container never passes it
to Tivio, so no container variable or line in `/config/overrides.env` can
turn it on.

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
| Mediathek | Nothing to enter: an access without credentials, see [Mediathek](#mediathek) |

On the source page, under **Accesses**, click **Add access**. Each access
shows its state:

| State | Meaning |
| --- | --- |
| Free | Nobody uses it yet |
| Granted to you | You can choose it for your own profiles |
| Granted to someone else | Root granted it to another account. You never see which one |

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

### Mediathek

The **Mediathek** source adds streams of the German-language public
broadcasters (ARD and the regional broadcasters, ZDF, 3sat, ARTE, ORF, SRF,
KiKA, Phoenix) as extra streams next to those of your other sources, for
example `Mediathek · 3sat · 1080p` beside `Jellyfin · 1080p`. The app plays
straight from the broadcaster's server; Tivio only hands out the address and
hosts nothing, and the video does not pass through Tivio, also not for
accounts on the home network.

- **Only matched titles.** The Mediathek delivers streams only for movies and
  episodes that Tivio can match with certainty to a title of TMDB or TVDB.
  There is no catalogue, no home screen row and no browsing, and no news,
  magazines or regional programmes. If the match is unclear (several films
  with the same title, a remake, several different episodes), there is no
  stream: no stream beats a wrong one.
- **Set up.** Only Root adds the source, with the **Add Mediathek** button
  under **Administration → All sources** (not via **Add source**). There is
  at most one per installation, and it needs no
  address and no credentials. Adding it creates an access “Mediathek”. Like
  any other access, Root grants it to accounts and assigns it to profiles;
  for further accounts Root adds further Mediathek accesses. Mediathek
  accesses cannot be submitted. The status of the film list (loaded when,
  number of entries, last error) is shown in a panel on the source's page;
  the Mediathek has no connection test. A new
  assignment goes to the end of the profile's order, and Root can reorder it.
- **Keys.** The match uses TMDB and TVDB, both optional:

  | Keys | What the Mediathek delivers |
  | --- | --- |
  | TMDB and TVDB | Movies and episodes; episode names from both services |
  | Only TMDB | Movies and episodes; episode names from TMDB |
  | Only TVDB | Only episodes that have a TVDB id; no movies (runtime and year come from TMDB) |
  | Neither | Nothing |

  TMDB means the key of the profile or Root, or `TMDB_API_KEY`; TVDB is the
  one Tivio's TVDB access provides. The source page shows a notice if no TMDB
  key is available.
- **Geo restriction.** Many broadcasts run only in some countries. Tivio
  decides by the country of the device and offers a stream only where it
  can play. The country comes from an offline database that ships in the
  image (no lookup at a third party); a device on the home network counts as
  being in the country of the server. If the country cannot be determined,
  the stream is offered. A restricted stream carries a note in its name, for
  example `Mediathek · 3sat · 1080p · nur DACH` or `nur DE`; SRF streams are
  treated as `nur CH`.
- **Versions.** Beside the normal version Tivio offers further ones with a
  note: `AD` (audio description), `Klare Sprache`, `DGS` (sign language) and
  `OV` (original version). The normal version comes first.
- **Contents disappear.** Broadcasters keep titles online only for a limited
  time. When the availability ends, the stream is gone, and so is the title's
  Mediathek stream in the app.
- **Film list.** Tivio fetches the film list of the
  [MediathekView](https://mediathekview.de) project every 6 hours, gently
  (only if it changed), keeps an index in memory and keeps the old one if a
  fetch fails. Only this fetch, plus the usual TMDB and TVDB requests, goes
  to the outside; what your household watches is not sent to a Mediathek
  service. Right after a restart the Mediathek delivers nothing until the
  list is loaded; the other sources are not delayed. If the first load
  fails, Tivio tries again after 5, 15 and 30 minutes, then hourly. When you
  delete the source, Tivio frees the index.
- **Request status.** The status page of a request does not always count an
  episode that only the Mediathek has as available; it may still show it as
  requestable although the stream list has a Mediathek stream. This is on
  purpose: cautious rather than wrong.
- **Image and attribution.** The country database is DB-IP Lite
  (CC BY 4.0): IP Geolocation by [DB-IP](https://db-ip.com). It updates with
  the image; see [NOTICE](https://github.com/Arrgh106/Tivio/blob/main/NOTICE).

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
| Submitted | Waiting for Root's decision |
| Accepted | Root may grant its accesses to other accounts |
| Rejected | Root said no. You keep using it and can submit it again |

Your own grants and assignments keep working in every status. Root sources
are always accepted. To share a source with other accounts, see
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

Tivio manages the add-on automatically; the web UI has no add-on list. In
the apps you can reorder or disable it, but sync does not delete it. While
Root has **Serve info** on, it is the only add-on of every
profile and the apps cannot change it (see
[What Tivio delivers to the apps](/Tivio/guides/administration/#what-tivio-delivers-to-the-apps)).

Profiles with the right to request also get the add-on without a source, as
long as Radarr or Sonarr is set up. If none of their sources has a title, the
list then holds request or status entries instead of streams; see
[Requests](/Tivio/guides/requests/).

The apps ask for titles by IMDb or TMDB id. To map IMDb ids to TMDB ids, Tivio
uses the TMDB key (v3) of the profile, else the central key of Root
(**Administration → Integrations**), else the one of profile 1,
else `TMDB_API_KEY`. Without any key, titles requested by IMDb id are only found
in sources that know that IMDb id themselves.

### Series in DVD or absolute order

If Root has stored a TVDB access (**Administration → Integrations → TVDB**),
Tivio matches the episodes of a series in Jellyfin and Plex by the TVDB
episode id instead of by season and episode number. So a series that is in DVD
or absolute order in the source plays the right file.

- **Jellyfin:** the episodes need the TVDB id (`ProviderIds.Tvdb`), usually
  from the Jellyfin TVDB plugin.
- **Plex:** the episodes need a `tvdb://` GUID.
- Double episodes (two parts in one file, such as a two-part pilot) are
  recognised by air date and length: the file aired on the day of both parts
  (one day of tolerance, as sources may shift dates by their time zone),
  carries the first part's TVDB id or a DVD-only TVDB entry, and runs at least
  1.5 times as long as the season's other episodes. An episode whose TVDB id
  is a DVD-only entry (not in the aired order) is still matched by its
  numbers. If nothing is clear and the episode with the requested numbers
  carries the TVDB id of another aired episode, Tivio delivers no stream from
  that source rather than a wrong episode.
- Without a stored key, if the series' episodes in the source carry no TVDB
  ids, if TVDB is slow or not reachable, and for Xtream sources, Tivio
  matches by season and episode numbers as before.
- The TVDB lookup takes about 2 seconds at most and counts into each
  source's usual time limit: a stream list never takes longer overall than
  without TVDB. TVDB's answers are cached (series 7 days, episode lists
  1 day, failures 2 minutes), so later requests hardly wait.
- The apps are not affected and need no change.

### Series episode lists

With a TVDB access, the Tivio add-on also delivers the **episode list** of a
series itself (the `meta` resource, see the
[app contract for series](/Tivio/reference/app-contract-series/)). The list
holds every episode TVDB knows, in the order of the series, each marked
**available** or not. Every episode has a fixed id, so the app plays exactly
the episode it shows. The apps get these lists only once Root turns on
**Serve info** (Integrations → Settings, off at first; see
[Administration](/Tivio/guides/administration/#what-tivio-delivers-to-the-apps)).

- **Order detection.** Tivio compares the library of all Jellyfin and Plex
  sources of the instance (season, episode, TVDB id) with TVDB's orders
  (aired, DVD, absolute) and takes the one with the most matches; on a tie,
  or without library matches, the aired order. The result is kept for one day.
  The order is the same for all accounts. If a source does not answer (error,
  or no answer within 6 seconds), the detection is incomplete: nothing is
  stored, the last stored order (else aired) serves for 2 minutes. The
  detection runs once per series in the background; a stream request never
  starts one (it uses the stored order).
- **Set it yourself.** Root can fix the order per series on the page
  **Administration → Episode order**
  (see [Administration](/Tivio/guides/administration/#episode-order)). A
  fixed order beats the detection and applies at once.
- **Streams.** A request with an episode id is matched in every source in
  that source's own numbering: Jellyfin and Plex by the TVDB id of the
  episode, otherwise by the number in the order of that source.
- **Xtream.** Xtream providers usually number by TMDB. Tivio maps the TVDB
  episode to the TMDB episode by air date (season lists of TMDB, central TMDB
  key of Root; ties by position within the day). If TMDB merges two TVDB
  parts into one episode, both parts point to that one. Episodes a day apart
  (daily shows) map only if TMDB has exactly as many there, on the same days;
  a list TMDB dates a day off counts as unclear. Aired numbers are
  used only when no TMDB mapping is possible at all (no central key, TMDB has
  no such series, season unknown).
- **Safety rule.** If the mapping is unclear or TMDB fails, there is **no**
  Xtream stream: no stream beats a wrong one.
- **Available.** The mark is computed per profile from the profile's own
  sources (Jellyfin, Plex, Xtream) and may be a few hours old (cached, 6
  hours; 2 minutes if a source could not be read).
- **Without TVDB.** Without a TVDB access, and for a series TVDB does not
  know, the add-on delivers TMDB's episode list instead (TMDB's seasons and
  numbers, central TMDB key of Root). Its episodes are found in the sources
  by air date: through the matching TVDB episode where there is one, else
  Jellyfin and Plex only when their air date matches TMDB's within a day,
  Xtream by TMDB's numbers. No stream rather than a wrong one.
- With a TVDB error or after 4 seconds the add-on answers `meta` with 404,
  and the app falls back to its next metadata add-on, if it has one.

### Info, catalogs and subtitles

Besides streams and episode lists, the Tivio add-on can also deliver the
info pages of movies (TMDB), the home screen rows and search (TMDB), seasonal
collections and subtitles (OpenSubtitles v3). Root switches on the info
(and with it rows, search and collections) and the subtitles under
**Administration → Integrations → Settings**; see
[What Tivio delivers to the apps](/Tivio/guides/administration/#what-tivio-delivers-to-the-apps).
The sources still only deliver the streams: rows and search show what TMDB
lists, and the info page marks whether a source of the profile has the title
(**available**). Subtitles are found by the title's IMDb id and, for
episodes, by season and episode.

### When new titles show up

Tivio keeps an index of each source's library to answer requests quickly:

- **Jellyfin and Plex:** the index is refreshed every 15 minutes. A title you
  just added appears in the apps after at most 15 minutes.
- **Xtream:** the catalogue is loaded on first access and refreshed every
  6 hours in the background.
- **Mediathek:** the film list is fetched every 6 hours, see
  [Mediathek](#mediathek).

## Edit and delete

Changes to a source apply right away to every profile it is assigned to.
Renaming keeps the status. If you change the address or the admin API key of
an **accepted** source, it goes back to **submitted**: Root has to look
at it again, and grants to other accounts go with their assignments.

Deleting a source removes it with all its accesses, grants and assignments,
also from the profiles of other accounts that had an access granted.
