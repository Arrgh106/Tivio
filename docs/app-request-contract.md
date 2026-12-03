# App contract: requests to Radarr and Sonarr

This document is the complete contract between the Tivio backend and the
Tivio apps (TivioMobile, the tvOS app, later forks) for requesting movies
and series. An app session needs nothing else to implement it.

## Purpose

When a profile opens a movie or episode that none of its sources has, the
Tivio add-on can offer to request it in Radarr (movies) or Sonarr (series).
The offer comes as extra entries in the add-on's normal stream list
(`GET /addon/{key}/stream/{type}/{id}.json`):

- **Request entries** ("Request movie"; for an episode "Request episode 2"
  and "Request season 1") while the title can be requested.
- **One status entry** ("Downloading – 45 % · 12 min left", "Requested –
  searching", …) once it is requested.

Apps that do not know this contract (original Nuvio apps) play the entry's
`url`: a short silent clip that carries out the request and says what
happened ("fallback"). Tivio apps instead recognise the entry by its marker,
show it as a button and a live status, request with a `POST` in the
background, and reload the stream list as soon as the title is playable.

When the backend shows these entries (for the app's information only; the
app does not decide it):

- the profile has the right "may request" (set by root in the admin UI),
- Radarr (movies) or Sonarr (series) is fully set up,
- every source of the profile answered and none has the title (a failing
  source means: no request or status entries at all),
- the title has a TMDB id (and, for a series, a TVDB id).

## Recognising an entry

An entry belongs to this contract if and only if it has the object
`behaviorHints.tivioRequest`. Nothing else in the entry (name, title, url)
may be used to recognise it.

```json
{
  "name": "Tivio",
  "title": "Request movie\nThe Matrix",
  "url": "https://tivio.example/addon/KEY/anfrage/BLOB_MOVIE.mp4",
  "behaviorHints": {
    "tivioRequest": {
      "version": 1,
      "kind": "movie",
      "state": "requestable",
      "label": "Request movie",
      "requestUrl": "https://tivio.example/addon/KEY/anfrage/BLOB_MOVIE",
      "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS",
      "live": true
    }
  }
}
```

- `name` is always `Tivio`; `title` is the label, then a newline and the
  title's name when TMDB told it. Use `label` from the marker for display,
  not `title`.
- `url` is the fallback clip for other apps. **A Tivio app never plays or
  fetches it.**
- There is no `bingeGroup` and no `filename`; `behaviorHints` holds nothing
  but `tivioRequest`.
- The order of JSON keys is not significant.

## Marker fields (`behaviorHints.tivioRequest`)

| Field | Type | Present | Meaning |
|---|---|---|---|
| `version` | integer | always | Contract version, currently `1`. |
| `kind` | string | always | `movie`, `episode` or `season`: what this entry requests. A status entry of a movie is `movie`, of an episode `season`. Earlier backends also sent `series` (the whole series); this backend no longer offers it, but apps must keep accepting it (and any other unknown `kind`) and treat it like the others. |
| `state` | string | always | The state, see [States](#states). |
| `label` | string | always | Ready-made display text in the profile's language (German or English). Show it as is. |
| `progress` | integer 0–100 (whole number) | `state` = `downloading` | Downloaded share in percent. |
| `eta` | string, ISO 8601 time in UTC, whole seconds (`2026-12-03T12:12:00Z`) | `downloading`, when Radarr/Sonarr knows it | Expected end of the download (absolute time; remaining time = `eta` minus now). `progress` and `eta` always come from the same Radarr/Sonarr reading. The label already contains the remaining time. |
| `availableFrom` | string, `YYYY-MM-DD` | `waiting_release`, when the date is known | Day the title is released (movie: digital/physical release or cinema start, after Radarr's setting; episode: air date). |
| `requestUrl` | string (URL) | only when `state` = `requestable` | `POST` requests what this entry offers. |
| `statusUrl` | string (URL) | always | `GET` returns the current state. All entries of one page share it. |
| `live` | boolean | when `statusUrl` can answer live | `true`: `statusUrl` also sends the state as Server-Sent Events, see [Live status](#live-status-server-sent-events). Missing (older backends): poll only. |

An episode page in state `requestable` has two request entries, in this
order: `kind` `episode` (only the opened episode) and `kind` `season` (its
whole season), each with its own `requestUrl` and the same `statusUrl`. A
movie page has one entry. A page in any other state has exactly one status
entry, without `requestUrl`.

## States

| `state` | Meaning | Extra fields | Label (English / German) |
|---|---|---|---|
| `requestable` | Not in Radarr/Sonarr, or not monitored: the movie, or for an episode the episode itself or its series (an unmonitored season alone does not count: a requested episode stays monitored in a season that is off). An episode already in the queue or with its file shows that state instead, even in an unmonitored series. | `requestUrl` (marker only) | `Request movie` / `Film anfragen`; `Request episode {n}` / `Folge {n} anfragen`; `Request season {n}` / `Staffel {n} anfragen` |
| `requested` | Requested, Radarr/Sonarr is searching. | – | `Requested – searching` / `Angefragt – wird gesucht` |
| `downloading` | In the download queue. | `progress`, `eta`? | `Downloading – 45 %` / `Wird geladen – 45 %`, plus ` · 12 min left` / ` · noch 12 min` when the remaining time is known |
| `importing` | Download finished (also while the download client still unpacks it), Radarr/Sonarr moves it into the library. | – | `Importing` / `Wird übernommen` |
| `waiting_release` | Monitored, not released yet. | `availableFrom`? | `Requested – releases on 2027-01-15` / `Angefragt – erscheint am 15.01.2027` (without a date: `Requested – searching`) |
| `available_soon` | The file is there, but no source (e.g. Jellyfin) lists it yet. Tivio then refreshes the library indexes of the profile's sources in the background (each at most once a minute), so once the media server has picked up the file, `available` usually follows within about a minute. A series the media server did not know before can take several minutes longer (it first fetches the series' metadata and scans its library). | – | `Available – shows up shortly` / `Vorhanden – erscheint in Kürze` |
| `available` | A source of the profile now has the title. | – | `Available now` / `Jetzt verfügbar` |
| `error` | The request failed (Radarr/Sonarr unreachable, rejected it, …). | – | `Request failed – please try again later` / `Anfrage fehlgeschlagen – bitte später erneut versuchen` |
| `rate_limited` | The profile made too many requests (20 per hour). | – | `Too many requests – please try again later` / `Zu viele Anfragen – bitte später erneut versuchen` |

In the stream list, markers carry `requestable`, `requested`, `downloading`,
`importing`, `waiting_release` and `available_soon`. `available` comes only
from `statusUrl`; `error` and `rate_limited` only from `POST requestUrl`.
Apps must still accept every state in both places (see
[Compatibility](#compatibility)).

## Rules for apps

1. **Show the entry as a button or status row**, with `label`. A
   `requestable` entry is a button ("Request movie", "Request episode 2",
   "Request season 1"); any other state is a non-tappable status
   (progress bar for `downloading` is fine).
2. **Never play the entry's `url`**, never prefetch it, never pass it to a
   player, never open it in a browser. It is only for apps without this
   contract.
3. **Exclude marked entries from autoplay** and from "play the first
   stream" logic. A stream list that contains only marked entries has
   nothing to play.
4. **Request on a deliberate tap only:** `POST requestUrl` (see below) when
   the user taps a `requestable` entry. Never on page load, never on focus,
   never as a retry loop. Show the answer's `label` and `state` right away.
5. **Follow `statusUrl` while the page is open** (and the app is in the
   foreground); stop when the page closes or the app goes to the
   background. Start when the page shows a marked entry or after a `POST`.
   - **Marker with `"live": true`:** open the live status (see
     [Live status](#live-status-server-sent-events)) and keep it open while
     the page is open and the app is in the foreground; close it when the
     page closes or the app goes to the background. When the connection
     drops (network, server restart, the server's 10-minute limit), connect
     again after 2 seconds, then with growing waits (for example doubling)
     up to at most 30 seconds; in between, poll `GET statusUrl` as below.
     A successful connection starts the waits from 2 seconds again.
   - **Without `live`, or when the live status answers `429`:** poll
     `statusUrl` every 10–30 seconds. Do not poll faster than every 10
     seconds: each call also searches the profile's sources. While the
     state is `downloading`, apps may poll at the lower bound (every 10
     seconds). After a `429`, keep polling for this page; try live again
     the next time the page opens.
6. **On `available`:** stop polling (the live status ends by itself), reload the stream list
   (`GET /addon/{key}/stream/…`); the marked entries are gone and the real
   streams are there. If the user asked to play (or the app's autoplay is
   on), start the first real stream.
7. **On `error`:** show the label; the user may tap again (a new
   `POST requestUrl` tries again).
8. **On `rate_limited`:** show the label; another tap will not help for up
   to an hour.
9. **After a `POST` answered `requested`**, `statusUrl` (and the stream
   list) report `requested` even while Radarr/Sonarr is still adding the
   title in the background, so the button does not come back. Apps may
   still debounce the button against double taps; a second `POST` is
   harmless anyway (see below).
10. **When `statusUrl` reports `requestable` and the app holds no
    `requestUrl`** (the page was a status entry before), reload the stream
    list to get fresh request entries.
11. **On 404** from either URL (also when opening the live status), reload the stream list: the link expired
    (links live 24 hours from the stream list that issued them), the profile
    lost the right, or the service was removed. The reloaded list shows what
    is possible now (possibly no entries).
12. **Showing a download.** For `downloading`, an app may build its own
    display from `progress` and `eta` instead of showing `label` as is (in
    the app's language), and may carry progress and remaining time forward
    between two polls, estimated from `eta` or from the change between
    answers (or events). It must never show more than 99 % before the backend reports
    another state, and never move backwards. For every other state,
    `label` is shown as is.

## `POST requestUrl`

```
POST https://tivio.example/addon/KEY/anfrage/BLOB_MOVIE
```

- No body, no special headers, no authentication beyond the URL itself
  (the add-on key in the path plus a sealed blob bound to that key). Treat
  the URL as a secret like the add-on URL; never log it.
- The URL may also be sent with the `.mp4` ending of the entry's `url`; it
  is the same request. Send it as given in `requestUrl`.
- Carries out the request in Radarr/Sonarr (movie: add and search; episode:
  monitor and search only that episode, a series Sonarr does not have yet
  is added with every season unmonitored; season: monitor and search that
  season). A season request also switches the series itself on; an
  episode request never does (a paused series stays paused, only the
  episode is monitored and searched). Otherwise existing settings in
  Radarr/Sonarr are never replaced.
- One request per profile and scope (movie, episode, season) is
  carried out at most once in 10 minutes: further `POST`s (or taps on the
  fallback clip) in that window get the result of the first one without a
  second request. After a failure the next `POST` tries again.
- At most 20 requests per profile and hour; then `rate_limited`.
- Waits at most about 5 seconds for Radarr/Sonarr (about 2 more when it
  then asks for the fresh state). If the request takes longer, the answer
  is `requested` and the request finishes in the background. Use a client
  timeout of at least 15 seconds.
- Every carried-out request is written to Tivio's audit log with the
  profile.

**Answer:** `200` with `Content-Type: application/json`:

```json
{"state": "requested", "label": "Requested – searching"}
```

The fields are those of the marker without `version`, `kind`, `requestUrl`
and `statusUrl`: `state`, `label`, and when they apply `progress`, `eta`,
`availableFrom`. Possible states:

| Outcome | `state` |
|---|---|
| Requested now, or still running after the wait | `requested` |
| Radarr/Sonarr already had it requested or downloading | the fresh state (`requested`, `downloading`, `importing`, `waiting_release`, …) |
| The file is already there | `available_soon` |
| Failed | `error` |
| Too many requests | `rate_limited` |

**`404` with an empty body** when the link is invalid, expired (24 h),
issued for another key or profile, the profile may no longer request, the
service is not set up (any more), the URL is a `statusUrl` blob (status
entries cannot request), or it is the `requestUrl` of a `series` entry from
an earlier backend (whole-series requests are no longer carried out). Other methods on the path: `405`.

## `GET statusUrl`

```
GET https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS
```

- Never requests anything.
- With `Accept: text/event-stream` (when the marker has `"live": true`):
  the live status instead, see
  [Live status](#live-status-server-sent-events).
- First searches the profile's sources exactly like the stream list. If one
  has the title: `available`. Otherwise the state in Radarr/Sonarr (Tivio
  keeps it for 15 seconds, 5 seconds while a download runs, so many apps
  polling do not load the service; `progress` and `eta` of a cached answer
  still belong together).
  A failing source does not change the answer; the state then comes from
  Radarr/Sonarr. If Radarr/Sonarr does not answer within 2 seconds the
  answer is `requestable`.
- While a request of this profile for the page (the movie, the episode or
  its season) is running, or was answered `requested` (or
  already downloading) within the last 10 minutes, the answer is
  `requested` instead of `requestable`. The stream list does the same.
- `200` with `Content-Type: application/json` and
  `Cache-Control: no-store`; same fields as the `POST` answer.
- `404` with an empty body in the same cases as for `POST` (invalid,
  expired, right revoked, service removed).

## Live status (Server-Sent Events)

Available when the marker has `"live": true` (Tivio from the image built
with the commit that introduced it). Apps rely on the field, never on a
backend version: without it, poll.

```
GET https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS
Accept: text/event-stream
```

- The same URL as `statusUrl`; only the `Accept` header differs. Without
  `Accept: text/event-stream` the answer is the one-time JSON as before.
- Never requests anything, like `GET statusUrl`.
- **Answer:** `200` with `Content-Type: text/event-stream`,
  `Cache-Control: no-store`, `X-Accel-Buffering: no` and the CORS headers
  below; the connection stays open.
- **Events:** every event is `event: status` with one `data:` line, a JSON
  object with the fields of the `GET statusUrl` answer (`state`, `label`,
  and when they apply `progress`, `eta`, `availableFrom`).
  - The first event comes at once (as soon as the state is known, usually
    within a few seconds) with the current state.
  - After that, an event whenever `state`, `progress` (whole percent),
    `eta` or `label` changes; never twice the same.
  - The backend looks about every 2.5 seconds while a download runs,
    otherwise about every 7.5 seconds; the profile's sources are searched
    at most every 10 seconds (and once more when the state turns
    `available_soon`). All connections on one page share this one lookup.
  - When Radarr/Sonarr briefly fails or does not answer, no event is sent:
    the last state stays (about 10 seconds, 4 lookups in a row). Only
    longer failures bring the usual answer (`requestable`, see
    `GET statusUrl`). Only if the very first lookup of a connection
    fails does its first event carry that answer.
- **Pings:** a comment line `: ping` at least every 15 seconds. Ignore it
  (it keeps proxies from closing an idle connection).
- **End:** after the `available` event the server closes the connection.
  It also closes it after 10 minutes, when the profile loses the right
  (or the service or key goes), and when the service shuts down: connect
  again as rule 5 says (a revoked right then answers 404).
- **Errors (no stream):** `404` with an empty body in the same cases as
  `GET statusUrl`; `429` with an empty body when the profile already has 5
  live connections open (poll instead).
- Proxies in front of Tivio must pass the stream on unbuffered. Nginx
  (and Nginx Proxy Manager) honour `X-Accel-Buffering: no`; the
  all-in-one image's own proxy passes event streams on at once and does
  not compress them.

A complete live status of a movie request (`data` as sent, one line each;
the blank lines end the events):

```
event: status
data: {"state":"requested","label":"Requested – searching"}

: ping

event: status
data: {"state":"downloading","progress":3,"eta":"2026-12-03T12:40:00Z","label":"Downloading – 3 % · 40 min left"}

event: status
data: {"state":"downloading","progress":4,"eta":"2026-12-03T12:40:00Z","label":"Downloading – 4 % · 40 min left"}

event: status
data: {"state":"downloading","progress":45,"eta":"2026-12-03T12:12:00Z","label":"Downloading – 45 % · 12 min left"}

: ping

event: status
data: {"state":"downloading","progress":99,"eta":"2026-12-03T12:00:12Z","label":"Downloading – 99 % · 1 min left"}

event: status
data: {"state":"importing","label":"Importing"}

event: status
data: {"state":"available_soon","label":"Available – shows up shortly"}

: ping

event: status
data: {"state":"available","label":"Available now"}

```

After the last event the server closes the connection; the app reloads
the stream list.

## HTTP details and CORS

Every answer under `/addon/{key}/…` carries:

```
Cache-Control: no-store
Access-Control-Allow-Origin: *
Access-Control-Allow-Methods: GET, POST, OPTIONS
Access-Control-Allow-Headers: *
```

`OPTIONS` (CORS preflight) on `requestUrl` and `statusUrl` answers `204`
with these headers, so web apps may `POST` from any origin. The live status
answers with these headers too (and `Content-Type: text/event-stream`,
`X-Accel-Buffering: no`).

## Compatibility

- The contract only grows: new fields and new states may be added, existing
  fields keep their name, type and meaning. `version` stays `1` as long as
  that holds.
- Apps ignore fields they do not know.
- An unknown `state` is shown as a non-tappable status with its `label`
  (no button, no `POST`); keep polling `statusUrl`.
- A marker with a `version` higher than the app knows is shown the same
  way: label only, never play `url`.
- `label` is always present and always meant for display, so an app can
  show any state without understanding it.

## Examples per state

`KEY` is the add-on key, `BLOB_…` are sealed link blobs (opaque,
URL-safe base64). Every marker of this backend also carries `"live": true`;
the examples below leave it out. Marker examples show `behaviorHints.tivioRequest`; the
whole entry looks like the one under [Recognising an entry](#recognising-an-entry),
with `title` = label + newline + title name and `url` = the entry's clip
link (for status entries `…/anfrage/BLOB_STATUS.mp4`). Answers are what
`statusUrl` or `POST requestUrl` return.

### `requestable`

Marker (movie):

```json
{
  "version": 1, "kind": "movie", "state": "requestable", "label": "Request movie",
  "requestUrl": "https://tivio.example/addon/KEY/anfrage/BLOB_MOVIE",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Markers (episode S01E02 of a series; two entries in this order, German
profile):

```json
{
  "version": 1, "kind": "episode", "state": "requestable", "label": "Folge 2 anfragen",
  "requestUrl": "https://tivio.example/addon/KEY/anfrage/BLOB_EPISODE",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

```json
{
  "version": 1, "kind": "season", "state": "requestable", "label": "Staffel 1 anfragen",
  "requestUrl": "https://tivio.example/addon/KEY/anfrage/BLOB_SEASON",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer (`statusUrl`; never from `POST`):

```json
{"state": "requestable", "label": "Request movie"}
```

### `requested`

Marker:

```json
{
  "version": 1, "kind": "movie", "state": "requested", "label": "Requested – searching",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer:

```json
{"state": "requested", "label": "Requested – searching"}
```

### `downloading`

Marker:

```json
{
  "version": 1, "kind": "movie", "state": "downloading", "progress": 45,
  "eta": "2026-12-03T12:12:00Z", "label": "Downloading – 45 % · 12 min left",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer (here without a known end: no `eta`, no remaining time in the label):

```json
{"state": "downloading", "progress": 45, "label": "Downloading – 45 %"}
```

### `importing`

Marker:

```json
{
  "version": 1, "kind": "season", "state": "importing", "label": "Importing",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer:

```json
{"state": "importing", "label": "Importing"}
```

### `waiting_release`

Marker (German profile):

```json
{
  "version": 1, "kind": "season", "state": "waiting_release",
  "availableFrom": "2027-01-15", "label": "Angefragt – erscheint am 15.01.2027",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer:

```json
{"state": "waiting_release", "availableFrom": "2027-01-15", "label": "Requested – releases on 2027-01-15"}
```

### `available_soon`

Marker:

```json
{
  "version": 1, "kind": "movie", "state": "available_soon",
  "label": "Available – shows up shortly",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer (also the `POST` answer when the file was already there):

```json
{"state": "available_soon", "label": "Available – shows up shortly"}
```

### `available`

Marker (not produced in the stream list today, because the list then has
real streams instead; handle it like the answer):

```json
{
  "version": 1, "kind": "movie", "state": "available", "label": "Available now",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer (`statusUrl`): reload the stream list.

```json
{"state": "available", "label": "Available now"}
```

### `error`

Marker (not produced in the stream list today):

```json
{
  "version": 1, "kind": "movie", "state": "error",
  "label": "Request failed – please try again later",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer (`POST requestUrl`):

```json
{"state": "error", "label": "Request failed – please try again later"}
```

### `rate_limited`

Marker (not produced in the stream list today):

```json
{
  "version": 1, "kind": "movie", "state": "rate_limited",
  "label": "Too many requests – please try again later",
  "statusUrl": "https://tivio.example/addon/KEY/anfrage-stand/BLOB_STATUS"
}
```

Answer (`POST requestUrl`, German profile):

```json
{"state": "rate_limited", "label": "Zu viele Anfragen – bitte später erneut versuchen"}
```

## Typical flow

1. App loads `GET /addon/KEY/stream/movie/tt0133093.json`; the list has one
   entry with `tivioRequest.state` = `requestable`.
2. App shows a "Request movie" button (not a playable stream) and opens
   the live status (`"live": true`; without it: polls `statusUrl` every
   15 s).
3. User taps: app sends `POST requestUrl`, gets
   `{"state":"requested","label":"Requested – searching"}` and shows it.
4. Events (or polls) bring `requested`, then `downloading` with
   `progress`, then `importing`, `available_soon`, finally `available`.
5. The live status ends (the app stops polling), the app reloads the
   stream list, which now has the real stream, and plays it if the user is
   waiting for it.
