---
title: Privacy policy
description: Privacy policy for a privately run Tivio server and the Tivio apps.
---

:::caution[Draft – have it reviewed before publishing]
This text is a draft for a privately run Tivio server and not legal advice.
Replace the details in square brackets. Whoever runs their own server
publishes the adapted version and points `/privacy` to it with
`TIVIO_PRIVACY_URL` (see [Configuration](/Tivio/reference/configuration/#tivio)).
The German version is authoritative.
:::

Last updated: [DD.MM.YYYY]

## 1. What this is about

Tivio is a privately run media service for family and friends. It consists
of a server (the "Tivio server"), a web interface and the Tivio apps for TV,
phone and tablet. With Tivio you watch films and series from the operator's
media sources, manage your profiles and keep your progress on all devices.
The software is open source ([Tivio](https://github.com/Arrgh106/Tivio)).

This policy describes which personal data is processed, why, for how long,
and what rights you have.

## 2. Controller

[First and last name]
[Street and number]
[Postcode and town]
E-mail: [e-mail address]

Tivio is not a commercial service. There is no data protection officer;
please contact the controller directly with any question.

## 3. What data is processed and why

### Account

- e-mail address and password (stored only as a hash),
- times of invitation, sign-up and last sign-in.

Purpose: your access to Tivio, sign-in, password reset and contact about
your account.

### Profiles and usage

- profiles (name, avatar, colour, optional profile PIN as a hash),
- playback progress, watched marks, library, collections and app settings,
- requests for films and series you make through Tivio (title, profile,
  time, status).

Purpose: the same state on all your devices, "continue watching", and
passing your requests on to the operator's media management.

### Devices and sessions

- name and kind of app (e.g. "Tivio TV", "Tivio Mobile"), app version,
  operating system, a random installation identifier and times of use,
- for sign-in with a code: the code, the device name and the time of
  confirmation.

Purpose: an overview of your signed-in devices, signing out single devices
and protection against misuse.

### Technical data (server logs)

Every request to the server technically involves: IP address, date and
time, requested address, status code, amount of data transferred, and the
identifier of the app or browser.

Purpose: operation, troubleshooting and security, such as detecting attacks
and limiting excessive requests.

### Cookies

The web interface only sets cookies that are technically necessary for your
sign-in (session) and to protect forms. There are no analytics, advertising
or tracking cookies and no embedded advertising or analytics services.

## 4. Legal bases

- Account, profiles, syncing between devices and requests: Art. 6(1)(b)
  GDPR (providing the service you were invited to).
- Server logs, misuse protection and backups: Art. 6(1)(f) GDPR (legitimate
  interest in a secure and working service).
- Technically necessary cookies: § 25(2) no. 2 TDDDG.
- Optional links to other services (e.g. Trakt): Art. 6(1)(a) GDPR
  (consent; you can withdraw it at any time by disconnecting the link).

## 5. Where the data is stored

All account, profile and usage data is stored on the operator's server in
[country, e.g. Germany]. Backups are kept [place of backups, e.g. on a drive
in the operator's household]. The data is not sold and not used for
advertising.

## 6. Third-party services

To show information about films and series, the **Tivio server** – not your
device – queries the following services. Only identifiers of titles and
episodes (e.g. IMDb number, season, episode) and the server's IP address are
sent, no data about you:

- **TMDB** (The Movie Database, USA): titles, descriptions, images, catalogues
  and search – <https://www.themoviedb.org/privacy-policy>
- **TheTVDB** (USA): episode lists and orders of series –
  <https://thetvdb.com/privacy-policy>
- **OpenSubtitles v3** (Stremio's public add-on): lists of available
  subtitles.

Your device loads images (posters, backgrounds) directly from the servers of
TMDB or TheTVDB, and subtitle files from OpenSubtitles; these services then
see your device's IP address. Videos come only from the operator's media
servers.

Only if you set it up yourself in the app:

- **Trakt** (USA): syncing watched marks and progress with your Trakt
  account – <https://trakt.tv/privacy>

Transfers to the USA are governed by the providers' privacy policies; where
available they rely on the EU-US Data Privacy Framework or standard
contractual clauses. Your data is not otherwise passed on to third parties.

## 7. How long data is kept

- Account, profiles and usage data: until you delete your account or the
  controller deletes it at your request.
- Signed-out devices: removed from the device list immediately.
- Server logs: at most [14] days.
- Backups: at most [30] days; older backups are deleted.

You can delete your account yourself in the web interface under
**Account**; this also deletes all profiles, histories and devices.

## 8. Your rights

You have the right of access (Art. 15 GDPR), rectification (Art. 16),
erasure (Art. 17), restriction of processing (Art. 18), data portability
(Art. 20) and to object to processing based on legitimate interests
(Art. 21). You can withdraw consent at any time for the future.

For access, a copy of your data or any other request, an informal message
to the controller is enough.

You can also lodge a complaint with a data protection supervisory
authority, for example the one where you live or [competent authority at
the controller's residence].

## 9. Children

A parent creates profiles for children in their own account. Children under
16 only get an account of their own with their parents' consent.

## 10. Security

The connection to Tivio is encrypted (HTTPS). Passwords and profile PINs are
stored only as hashes, access keys to other services encrypted. Only the
controller has access to administration.

## 11. Changes

This policy is updated when Tivio or the law changes. The version published
here applies.
