---
title: What is Tivio?
description: Self-hosted backend for the Tivio apps – for your family, your friends, or anyone you share your media with.
---

Self-hosted backend for the Tivio apps – for your family, your friends, or anyone you share your media with.

Tivio runs the backend for the Tivio apps on your own server. It suits a
family, a circle of friends or a small private provider alike. You invite
the people you share with, each of them gets an account with profiles, and
every profile sees exactly the Jellyfin, Plex and IPTV sources chosen for it.
The apps pick up those sources by themselves, so there is nothing to set up
on the TV or the phone.

## What it does

- **Accounts and profiles.** You, the operator, administer the server as
  **Root**, an account of its own for the web UI only. You invite people
  with an invitation link, so public sign-up stays off. Each account
  has up to 6 profiles, and its owner manages them.
- **Sources and accesses.** An account owner adds Jellyfin, Plex and Xtream
  (IPTV VOD movies and series) servers. Each source has a pool of
  **accesses**: one Jellyfin user, one Plex token of a restricted user or one
  Xtream login each. The owner grants accesses to themselves and ticks the
  profiles that use them. Nothing is preselected, so a kids' profile never
  gets a source by accident.
- **Submit and grant.** An owner can submit a source, with its pool of
  accesses, to Root. Root accepts or rejects it and grants single
  accesses to other accounts. Accounts never see each other: the owner only
  sees whether an access is free, theirs or granted to someone else, and the
  recipient sees the source's name and type, never its address or
  credentials.
- **Administration.** Root creates, bans and deletes accounts, hands out
  invitation and reset links, adds the servers of your home network as Root
  sources and grants their accesses, manages the profiles, sources, grants
  and profile assignments of every account and reads the audit log. Only the apps' private sync data stays out of reach.
- **App sync data.** Add-ons, watch progress, library, collections,
  watched items, TV and mobile settings and devices of the Tivio apps stay on
  your server. You can view and edit them in the web UI.

## How the apps get your media

Tivio installs a managed add-on into every profile that has at least one
source. When an app asks for a movie or an episode, the add-on looks the title
up on the profile's sources by its IMDb or TMDB id and returns direct stream
URLs. The app then plays the video straight from your media server. The video
never passes through Tivio.

In the app, these streams appear under the name **Tivio**, with the source
name and the quality, for example `Jellyfin · 1080p · DE`.

If Root has added the **Mediathek** source, the add-on offers in addition the
streams of the German-language public broadcasters for movies and episodes it
can match with certainty, for example `Mediathek · 3sat · 1080p`. Those too
play straight from the broadcaster's server, and not every one is available
in every country (see [Sources](/Tivio/guides/sources/#mediathek)).

## What it does not do

- No debrid, torrents or usenet. Tivio only knows the servers you add and,
  if Root enables it, the Mediathek of the public broadcasters.
- No transcoding or stream proxy. Your media server delivers the video.
- No media hosting. Tivio does not host or provide media.
- No e-mail. Invitation and reset links are shown once in the web UI, and you
  pass them on yourself.

## The pieces

Tivio runs as a single [Docker container](/Tivio/install/all-in-one/), on
[Unraid](/Tivio/install/unraid/) or any other Docker host. The backend that the apps
talk to is a Supabase stack (GoTrue, PostgREST, Storage, Edge Functions and
Postgres 17) behind an API gateway (Caddy, service `gateway`) and the edge
Caddy. Tivio itself is one Rust service next to it; the image
`ghcr.io/arrgh106/tivio` runs all of it in one container. It serves the web
UI under `/manage` and the add-on under `/addon`. The tool in the container
(`docker exec tivio tivio …`) checks, backs up and restores the whole
installation.

See [Architecture](/Tivio/reference/architecture/) for the details.

## Web UI language

The web UI is available in English and German. It follows the language of
your browser and falls back to German. This documentation uses the English
labels.

## Relation to Nuvio

Tivio is based on [NuvioMedia/self-host](https://github.com/NuvioMedia/self-host)
and works with the Tivio apps. The Nuvio apps do not connect to a Tivio
server. Import an account from the official Nuvio Cloud with
`tivio import-account`; an account backup in Nuvio's format
(`nuvio_account_backup`) can be restored. Tivio is an independent project and
is not affiliated with or endorsed by Nuvio.
