---
title: Privacy
description: Template for the privacy notice of a privately run Tivio server – to be adapted by the operator.
---

:::caution[Template – to be adapted by the operator]
This page is a template of the Tivio documentation, not legal advice and not
the notice of any particular server. Whoever runs a Tivio server adapts it
(name, contact, own additions such as backups or a reverse proxy in front)
and publishes it themselves; with `TIVIO_PRIVACY_URL`, `/privacy` then points
to that page (see [Configuration](/Tivio/reference/configuration/#tivio)).
Replace the terms in square brackets. The default address of `/privacy` is
the [German version](/Tivio/de/privacy/).
:::

## Who is responsible

**[Operator's name and address]** (“operator”) runs this media server
privately for family and friends, with the open-source software
[Tivio](https://github.com/Arrgh106/Tivio). Contact: **[e-mail address]**.

## What data is processed

| Data | Purpose |
| --- | --- |
| E-mail address and password (stored as a hash only) | Signing in to your account |
| Profiles (name, avatar, settings, PIN as a hash if set) | Profiles of the apps and the web UI |
| Watch progress, watched history, library, collections | Sync between your devices |
| Signed-in devices and sessions (device name, app, version, system, times) | Overview and sign-out under **Devices**, security |
| Requests to Radarr/Sonarr, if the operator allows them (title, profile, time) | Handling and tracking your requests |
| Server logs (including IP address, time, requested address) | Operation, troubleshooting, protection against misuse (e.g. the login brake) |
| Credentials of services you enter yourself (e.g. Trakt, own keys) | The respective feature |

There is **no tracking, no advertising and no analytics**.

## Where the data is stored

All data is stored on the operator's server
(**[location, e.g. “in the operator's home in Germany”]**). It is not sold
and not used for other purposes.

## Third-party services

For details, images and subtitles **the server** – not your device – asks
these services:

- **TMDB** (The Movie Database): titles, descriptions, images, ratings;
- **TheTVDB**: episode lists of series;
- **OpenSubtitles v3** (public Stremio add-on): subtitle lists.

Only title ids (such as IMDb, TMDB or TVDB ids) are sent, no account or
profile data. Your app loads images (posters, backgrounds) and subtitle files
directly from these services' servers, which see your IP address. Videos come
from the operator's media servers.

## How long data is kept and how to delete it

- Your data is kept as long as your account exists.
- You can delete your account with all profiles, histories and devices
  yourself in the web UI under **Account**, or ask the operator to do it.
- The operator deletes server logs after **[period, e.g. 14 days]** and
  backups after **[period]**.

## Your rights

You can ask for access to your data, its correction or deletion and the
restriction of its processing, and object to processing. Contact the
operator (see above). You can also complain to a data protection supervisory
authority.

Last updated: **[date]**
