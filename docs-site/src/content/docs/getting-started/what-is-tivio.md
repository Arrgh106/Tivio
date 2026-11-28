---
title: What is Tivio?
description: Tivio is a self-hosted household backend for the Nuvio apps, with your own Jellyfin, Plex and IPTV servers.
---

Tivio runs the backend for the Nuvio apps on your own server. Your household
gets accounts and profiles, and you decide which of your media servers each
profile sees. The apps pick up those sources by themselves, so there is
nothing to set up on the TV or the phone.

## What it does

- **Accounts and profiles.** Each account has up to 6 profiles. Profile 1 is
  the primary profile. Accounts are created by an administrator with an
  invitation link, so public sign-up stays off.
- **Sources.** An account owner adds Jellyfin, Plex and Xtream (IPTV VOD
  movies and series) servers and assigns them to profiles. Each profile gets
  its own restricted access: a Jellyfin user, a Plex token of a restricted
  user, or an Xtream login.
- **Offers.** An owner can offer a source to another account. The recipient
  decides which of its profiles get it, but never sees the address or the
  credentials.
- **Administration.** An instance admin creates, bans and deletes accounts,
  hands out invitation and reset links, makes other accounts admins, sees a
  list of all sources and reads the audit log.
- **App sync data.** Add-ons, plugins, watch progress, library, collections,
  watched items, TV and mobile settings and devices of the Nuvio apps stay on
  your server. You can view and edit them in the web UI.

## How the apps get your media

Tivio installs a managed add-on into every profile that has at least one
source. When an app asks for a movie or an episode, the add-on looks the title
up on the profile's sources by its IMDb or TMDB id and returns direct stream
URLs. The app then plays the video straight from your media server. The video
never passes through Tivio.

In the app, these streams appear under the name **Tivio**, with the source
name and the quality, for example `Jellyfin · 1080p · DE`.

## What it does not do

- No debrid, torrents or usenet. Tivio only knows the servers you add.
- No transcoding or stream proxy. Your media server delivers the video.
- No media hosting. Tivio does not host or provide media.
- No e-mail. Invitation and reset links are shown once in the web UI, and you
  pass them on yourself.

## The pieces

Tivio is one Docker Compose deployment. The backend that the apps talk to is a
Supabase stack (Kong, GoTrue, PostgREST, Storage, Edge Functions and
Postgres 17) behind Caddy. Tivio itself is one Rust service next to it
(image `ghcr.io/arrgh106/tivio`). It serves the web UI under `/manage` and the
add-on under `/addon`. The launcher script `./tivio` sets up, starts, checks,
backs up and restores the whole deployment.

See [Architecture](/Tivio/reference/architecture/) for the details.

## Web UI language

The web UI is available in English and German. It follows the language of
your browser and falls back to German. This documentation uses the English
labels.

## Relation to Nuvio

Tivio is based on [NuvioMedia/self-host](https://github.com/NuvioMedia/self-host)
and works with the Nuvio apps. It is an independent project and is not
affiliated with or endorsed by Nuvio. If you run Nuvio self-host today, see
[Upgrade from Nuvio self-host](/Tivio/upgrade-from-nuvio/).
