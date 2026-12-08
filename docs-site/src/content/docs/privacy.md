---
title: Privacy notice
description: The Tivio project processes no data of the users of a Tivio server. Whoever runs the server is responsible.
---

:::note[Did you get here from a Tivio app?]
Then the server your app is connected to is **not** part of the Tivio
project. The person who runs it is responsible for your data. They have not
set up their own privacy policy – please contact them directly with
questions and requests about your data.
:::

The German version of this page is authoritative.

Last updated: 07.12.2026

## 1. The Tivio project collects no data

Tivio is [open-source software for self-hosting](/Tivio/terms/). The project
runs no servers for users and has no access to other people's Tivio servers.

- Neither the Tivio server nor the Tivio apps send data to the Tivio
  project: no telemetry, no usage statistics, no crash reports, no
  advertising. The apps read no advertising or device identifiers.
- To the server whose address you enter, the apps send your account data
  plus an installation identifier created by the app, app name and version,
  system and device model.

## 2. Direct connections of the apps to third parties

Besides the server and the services it specifies, the apps connect directly
to third parties when you use a feature that needs it. These see your IP
address and the details listed:

| Feature | Provider | When | What is sent |
| --- | --- | --- | --- |
| Images (posters, backgrounds, cast) | TMDB (`image.tmdb.org`), other image hosts from the server's data (e.g. TheTVDB) | when shown | image address |
| Subtitle files | OpenSubtitles via Stremio (e.g. `subs5.strem.io`) | when a subtitle is loaded | file address |
| Age rating notices | tiffara.com | during playback; on by default, can be turned off in the settings | IMDb number of the title |
| Anime intro times | aniskip.com | when playing anime; "skip intro" on by default | MyAnimeList number, episode |
| Trailers | YouTube | when you play a trailer or trailers are shown | video ID; YouTube may set cookies |
| Audio subtitle sync | GitHub or Hugging Face (speech model), OpenSubtitles | only when you start the feature | model download; title and episode identifiers |
| P2P streams | public BitTorrent trackers and other peers | only when playing such a stream | info hash; your IP address is visible to other peers |
| Check for updates (Android) | GitHub | on tap, or if you turn on automatic checks | request for the latest version |
| Anime Skip, MDBList, TMDB, Trakt, Simkl | the respective provider | only if you connect them or enter a key yourself | credentials, title identifiers, for Trakt and Simkl watched and progress data |

Their privacy policies apply. The Tivio project receives nothing from these
connections.

## 3. Who is responsible for your data

All data that arises when using a Tivio server – account, profiles,
progress, devices, logs – is stored only on that server. The **controller**
within the meaning of the GDPR is solely whoever runs it. Address requests
for access, erasure and anything else to them.

## 4. Notes for operators

As the operator of a Tivio server you are responsible for data protection on
your server and should publish your own privacy policy (configurable in
Tivio with `TIVIO_PRIVACY_URL`, see
[Configuration](/Tivio/reference/configuration/#tivio)). As a basis: the
software typically processes

- accounts (e-mail address, password only as a hash),
- profiles (name, avatar, optional PIN as a hash), playback progress,
  watched marks, library, collections and app settings,
- signed-in devices and sessions (app, version, system, times),
- requests for titles, if you allow them,
- server logs (including IP address, time, requested address),
- only technically necessary cookies of the web interface (no analytics or
  advertising cookies).

Depending on your setup, your server fetches information from TMDB and
TheTVDB, subtitles through OpenSubtitles, lists from MDBList, Trakt and TMDB
for the home screen, and age ratings from Wikidata (Germany only; the countries' certification lists come from TMDB, no user data; sending identifiers of titles and
the addresses of the lists you enter, no user data); the apps load images and subtitle files directly from these
services. Users may optionally link services such as Trakt themselves. Which
of this applies to your server, how long you keep data and backups, and
where your server is located is up to you.

## 5. This website

This documentation is served through GitHub Pages. When you visit it, GitHub
processes technically necessary data such as your IP address; the
[GitHub General Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement)
applies. The Tivio project uses no cookies, no analytics and no embedded
third-party services on this website.

## 6. Contacting the project

Questions about the software itself go through
[GitHub](https://github.com/Arrgh106/Tivio) in public. The project cannot
answer requests about data on a particular Tivio server – that is a matter
for its operator.
