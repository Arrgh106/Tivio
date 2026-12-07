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

Last updated: [DD.MM.YYYY]

## 1. The Tivio project collects no data

Tivio is [open-source software for self-hosting](/Tivio/terms/). The project
runs no servers for users and has no access to other people's Tivio servers.

- Neither the Tivio server nor the Tivio apps send data to the Tivio
  project: no telemetry, no usage statistics, no crash reports, no
  advertising.
- The apps only connect to the server whose address you enter yourself, and
  to the services that server specifies.

## 2. Who is responsible for your data

All data that arises when using a Tivio server – account, profiles,
progress, devices, logs – is stored only on that server. The **controller**
within the meaning of the GDPR is solely whoever runs it. Address requests
for access, erasure and anything else to them.

## 3. Notes for operators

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
TheTVDB and subtitles through OpenSubtitles (sending identifiers of titles,
no user data); the apps load images and subtitle files directly from these
services. Users may optionally link services such as Trakt themselves. Which
of this applies to your server, how long you keep data and backups, and
where your server is located is up to you.

## 4. This website

This documentation is served through GitHub Pages. When you visit it, GitHub
processes technically necessary data such as your IP address; the
[GitHub General Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement)
applies. The Tivio project uses no cookies, no analytics and no embedded
third-party services on this website.

## 5. Contacting the project

Questions about the software itself go through
[GitHub](https://github.com/Arrgh106/Tivio) in public. The project cannot
answer requests about data on a particular Tivio server – that is a matter
for its operator.
