---
title: Requests
description: Let profiles request missing movies, episodes and seasons from the apps. Connect Radarr and Sonarr, choose who may request, and see what the request entries look like.
---

When a movie or an episode is missing in all sources of a profile, Tivio can
offer to request it. Tivio then adds the title to **Radarr** (movies) or
**Sonarr** (series) and starts the search. Once the download is imported and
your media server lists it, the title shows up as a normal stream in the
Tivio add-on.

Tivio does this by itself. You do not need Seerr, Overseerr or any other
request tool.

Only **Root** sets this up, under **Administration → Requests**. Without a
fully set up service, and for profiles without the right, nothing changes in
the apps.

## Set up Radarr and Sonarr

The page has two tabs: **Services** and **Rights**. The **Rights** tab shows
as a number how many profiles may request. Without JavaScript both parts are
shown one below the other.

Under **Services** each service has a row: on the left its logo, name and
what it is for (**Radarr** – movies, **Sonarr** – series), on the right its
fields. Each service is independent: you can set up just one of them.

1. Enter the **Address (URL)** of the service, for example
   `http://radarr:7878` or `http://sonarr:8989`. Root may use an address in
   the home network; the address you enter here is the only private address
   Tivio contacts for this.
2. Enter the **API key** (in Radarr or Sonarr under Settings → General). It
   is stored encrypted and never shown again: a stored key shows as dots
   with its last four characters and “stored”. **Change** lets you enter a
   new one. It cannot be removed on its own, because a service does not
   work without a key; that is what **Remove connection** is for (see
   below).
3. Click **Test connection**. The result appears next to the button. On
   success Tivio reads the choices from the service and offers them; before
   that the rows show the stored values (“Selectable after the test.”).
4. Choose the **Quality profile** and the **Root folder** that new titles
   get. For Radarr also choose the **Minimum availability** (**announced**,
   **in cinemas** or **released**; default **released**): from when Radarr
   counts a movie as available and starts to search for it.
5. As soon as something has changed, the bar **Unsaved settings** appears at
   the bottom. Click **Save changes** there. Only the service you changed is
   saved (both if you changed both). If one is refused, for example because
   the key is missing, nothing is saved and the message shows at that
   service.

A service without a complete setup (address, key, quality profile and root
folder) shows the note “Not fully set up – no requests of this type.” and
offers no requests.

Good to know:

- The stored API key is only sent to the stored address. If you change the
  address, you have to enter the key again; Tivio says “Please enter the API
  key again for a changed address.”
- If a stored key cannot be read (for example after the server secret
  changed), the key field shows “not readable” and “Not usable – please
  enter the API key again.” Until then the service counts as not set up.
- **Remove connection** (below the service's name, after a confirmation)
  deletes the service's address, key and choices from Tivio. Titles that are
  already in Radarr or Sonarr stay there.

## Who may request

The **Rights** tab lists every profile of every account (account · profile)
with a switch **may request**. It is off for all profiles until you turn it
on. Only profiles with the right see request entries in the apps; the switch
applies at once, without saving. On a phone each profile is a block of its
own, one below the other.

A profile with the right gets the managed Tivio add-on even if no source is
assigned to it, as long as at least one service is set up.

Request entries need a TMDB key (see below). If a profile with the right has
none and no server-wide key is set, it shows “No TMDB key – no request
entries”.

## What it looks like in the apps

The entries appear in the normal stream list of the Tivio add-on, under the
name “Tivio”, only when all of the following hold:

- the profile may request and the matching service is fully set up,
- **every** source of the profile answered and none has the title. If a
  source is down or too slow, there are no request entries at all, so an
  outage never leads to pointless requests,
- the title is known to TMDB, and a series also has a TVDB id (Sonarr needs
  it). Without one, the title gets no entries,
- Tivio can ask TMDB: that takes a TMDB key, the profile's own (set in the
  apps), else the central key Root stores under **Administration →
  Integrations**, else the one of profile 1 of the account, or the
  server-wide key [`TMDB_API_KEY`](/Tivio/reference/configuration/). Without
  a key there are no request entries.

| Situation | Entry (English / German) |
| --- | --- |
| Movie not in Radarr | **Request movie** / Film anfragen |
| Episode of a series, episode, season or series not monitored | **Request episode N** / Folge N anfragen, and **Request season N** / Staffel N anfragen |
| In the download queue | **Downloading – 45 %**, with the remaining time when known |
| Download finished, being imported | **Importing** |
| Requested, being searched | **Requested – searching** |
| Not released or aired yet | **Requested – releases on …** |
| File exists, no source lists it yet | **Available – shows up shortly** |

On **Available – shows up shortly**, Tivio refreshes the library overview of
the profile's sources in the background (Jellyfin, Plex; each at most once a
minute). Once the media server has picked up the file, the title usually
shows up within about a minute. A series the media server did not know
before can take several minutes longer, because it first fetches its
metadata and scans the whole library.

The texts follow the profile's language (German or English; other languages
get English). The status shown for a series is the one of the **episode that
is open**: if that episode is already monitored (even in a season that is
otherwise off), downloading or there, you see the status instead of the
request entries. If the series itself is not monitored in Sonarr, Sonarr
searches nothing; then you get the request entries again. **Request season
N** then turns on monitoring for the series, **Request episode N** does not:
a paused series stays paused, only the episode is monitored and searched
once.

**Request episode N** has Sonarr monitor and search only that one episode.
If Sonarr does not have the series yet, Tivio adds it with every season
unmonitored and then turns on just that episode; the seasons of a series
already there stay as they are. **Request season N** monitors and searches
the whole season of the open episode. A whole series can no longer be
requested in one go. A series Tivio adds does not monitor later new
seasons by itself; for a series already there that setting stays as it is.

A request that is still being processed in the background reports
**Requested – searching**, so the entry does not turn back into a button.

### In the Tivio apps

The Tivio apps recognise these entries by a marker. They show a button, send
the request in the background when you tap it, show the live status
(“Downloading – 45 %” and so on) and start playing as soon as a source has the
title. The technical contract for app developers is in
[`docs/app-request-contract.md`](https://github.com/arrgh106/Tivio/blob/main/docs/app-request-contract.md)
in the repository.

The apps keep a connection open for the live status while the page is open
(Server-Sent Events), so progress shows up within seconds without the app
asking again and again; without it they ask every 10–30 seconds. If Tivio
runs behind your own reverse proxy, it must pass such streams on
unbuffered: Nginx Proxy Manager does so by itself, because Tivio sends
`X-Accel-Buffering: no`. A proxy that buffers or cuts long connections
only makes the display lag; requests keep working.

### In other apps

Apps that do not know the marker (the original Nuvio apps) show the same
entries as ordinary streams. Tapping one plays a **short silent clip** that
carries out the request and tells you the result, for example “Requested”.
The clip is in the profile's language and shows a heading with one line
below it:

| Case | Clip (English) | Clip (German) |
| --- | --- | --- |
| Requested | **✓ Requested** – It will show up here once it has been downloaded. | **✓ Angefragt** – Erscheint hier, sobald der Titel geladen ist. |
| Already downloading | **Already downloading** – It will show up here once it is ready. | **Wird schon geladen** – Erscheint hier, sobald der Titel da ist. |
| Already there | **Already there** – It will show up shortly. | **Schon vorhanden** – Erscheint in Kürze. |
| Failed | **Request failed** – Please try again later. | **Anfrage fehlgeschlagen** – Bitte später erneut versuchen. |
| Too many requests | **Too many requests** – Please try again later. | **Zu viele Anfragen** – Bitte später erneut versuchen. |
| Request still running (no result yet) | **Request in progress …** – Check the list for its status in a moment. | **Anfrage läuft …** – Der Stand steht gleich in der Liste. |
| Status entry opened (triggers nothing) | **Not there yet** – The list shows its status. | **Noch nicht da** – Der Stand steht in der Liste. |
| Autoplay (see below) | **Not requested yet** – To request it, choose “Request …”. | **Noch nicht angefragt** – Zum Anfragen bitte „… anfragen“ auswählen. |

Some apps start the first stream of the list by themselves (autoplay). Tivio
does not let that trigger a request: if the entry is opened within about one
second after the list was delivered, the clip only says to **please select**
the request entry deliberately. Tap it again after that.

## Limits

- You request a single **episode** or a **season**, never the whole series
  at once.
- There is no anime type: series are added as standard series.
- There is no approval step. Every profile with the right requests
  immediately. There is a limit of 20 requests per profile and hour; after
  that the clip and the apps say “Too many requests”.
- The same request (same profile, title and scope) is carried out only once
  within 10 minutes; repeated taps get the result of the first one.
- Existing settings in Radarr and Sonarr are not overwritten: Tivio only
  adds its tag and monitors what you requested. The quality profile and
  folder of a title already there stay.
- The short confirmation clip may show up in “Continue watching” of an app
  or be reported to Trakt. Tivio cannot prevent that.
- If Radarr or Sonarr do not answer, the stream list is not delayed: the
  status lookup gives up after 2 seconds and shows the request entries
  instead.

## Security

- The API keys are stored encrypted with the server secret and never appear
  in pages, logs, links or error messages.
- A request link lives 24 hours and is bound to the add-on key of the
  profile. It contains only the kind, the title id, the season, the
  episode and the profile, so it cannot be used to reach other endpoints of Radarr or
  Sonarr. It is checked again on every call: the right and the setup must
  still be there.
- Every carried-out request gets a tag in Radarr or Sonarr that identifies
  the profile without personal data (`tivio-…`). Who is behind it shows the
  [audit log](/Tivio/guides/administration/#audit-log) in Tivio.
