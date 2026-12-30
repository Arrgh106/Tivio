---
title: App contract for series
description: The exact interface between the Tivio add-on and an app for series — meta, episode ids, stream requests, watched sync and attribution.
---

This page is the contract an app (or any Stremio-compatible client) follows to
show **Tivio's episode list** of a series and to play exactly the episode it
shows. It needs a TVDB access stored by Root; see
[Series episode lists](/Tivio/guides/sources/#series-episode-lists).

:::note[Changed by part C]
Since part C the add-on also delivers movie info, catalogs, search,
collections and subtitles, and series TVDB does not know get TMDB's episode
list. That is described in the
[app contract for catalogs, info and subtitles](/Tivio/reference/app-contract-teil-c/);
it takes precedence where the two differ. The changes to this page are
marked “Part C”.
:::

## Manifest

The add-on manifest at `/addon/{key}/manifest.json` lists

```json
"resources": ["stream", {"name": "meta", "types": ["movie", "series"], "idPrefixes": ["tt", "tmdb:", "tvdb:"]}],
"idPrefixes": ["tt", "tmdb:", "tvdb:"]
```

and `series` among the types (Part C: `meta` also for movies and `tmdb:`
ids, with it also `catalog`; with “Serve subtitles” also `subtitles`). The manifest is the same for every key, even
without a TVDB access, because apps cache it.

The `meta` resource is listed **only while Root's switch “Serve info”
(formerly “Serve episode lists to apps”) is on** (Integrations → Settings, off at
first, see [Administration](/Tivio/guides/administration/#what-tivio-delivers-to-the-apps)). While it is off, the
manifest lists `"resources": ["stream"]` (the `idPrefixes` stay, so streams by
fixed episode id keep working) and the meta endpoint answers 404. Root turns
it on once the apps follow this contract; an app must cope with both.

## Meta endpoint

`GET /addon/{key}/meta/series/{id}.json`, where `{id}` is `tt…` (IMDb),
`tvdb:<series id>` or (Part C) `tmdb:<series id>`. Any other id, another type
or an unknown key gives 404 without details, and so does every request while
Root's switch is off.

**404** means the series is confirmed unknown (or the key has no access):
the app falls back to its next `meta` add-on (for example Cinemeta) without
an error, if it has one.

When TVDB fails, rejects the access or has not answered within **4 seconds**,
Tivio serves the last list TVDB gave for the series (up to 7 days), also when
the TVDB access was removed (a removed access without one gets TMDB's list).
Without a last list otherwise the answer is **503** with
`Retry-After: <seconds>` (currently 5): the lookup goes on in the background.
The app then shows a loading state, waits `Retry-After` seconds and asks
again once; only if that fails as well does it fall back to its next `meta`
add-on. A 503 is not remembered as “no meta”.

**Part C:** without a TVDB access, and for a series TVDB does not know, the
answer is no longer 404 but TMDB's episode list (`order: "tmdb"`, episode ids
`<series>:tmdb:<TMDB episode id>`, TMDB attribution); see
[Series](/Tivio/reference/app-contract-teil-c/#series). A `tmdb:` series that
TVDB knows (found through TMDB) gets TVDB's list as described here.

### Answer

`{"meta": {...}}` with

- `id` (as requested), `type` (`series`), `name`, `description`, `poster`,
  `background`, `releaseInfo`, `genres`, `runtime` (a string such as
  `"44 min"`, the median of the episodes). `logo` only if the central TMDB key
  of Root is set and TMDB has one. `genres` is always sent (possibly empty); other empty fields are left out, never `null`.
  Tivio does **not** send `imdbRating`.
- `videos[]`, one entry per episode, sorted by season and episode:

| Field | Meaning |
| --- | --- |
| `id` | Fixed episode id, see below. Always use this one. |
| `title` | Episode title (Root's TMDB language default, else German; English where TVDB lacks it; `Episode N`, in German `Folge N`, if TVDB has no title). |
| `season`, `episode` | Display numbers in the order of the series (aired, DVD or absolute). Season 0 only if TVDB has specials in that order. |
| `released` | ISO time, `1997-07-27T00:00:00.000Z`. |
| `overview`, `thumbnail`, `runtime` | Optional. `runtime` is whole minutes (integer). |
| `available` | `true` if the episode exists in one of the **profile's own** sources (Jellyfin, Plex, Xtream). Computed per profile and cached, so it may be a few hours old. |
| `tvdb_id` | TVDB episode id. |
| `aired_season`, `aired_episode` | Position in TVDB's aired (`default`) order. **Optional**: absent for episodes TVDB lists only in DVD or absolute order (such as `7497869`). Trakt then uses `tvdb_id`. |

- `behaviorHints.tivio`:

```json
{"order": "aired|dvd|absolute", "order_source": "auto|admin",
 "attribution": "Daten von TheTVDB.com", "attribution_url": "https://thetvdb.com"}
```

### Example (Stargate SG-1, DVD order, 3 of 21 episodes)

```json
{
  "meta": {
    "id": "tt0118480",
    "type": "series",
    "name": "Stargate – Kommando SG-1",
    "description": "Ein Team.",
    "poster": "https://artworks.thetvdb.com/banners/posters/72449-1.jpg",
    "background": "https://artworks.thetvdb.com/banners/fanart/72449-1.jpg",
    "releaseInfo": "1997",
    "genres": ["Science Fiction"],
    "runtime": "44 min",
    "videos": [
      {"id": "tt0118480:tvdb:7497869", "title": "Das Tor zum Universum", "season": 1, "episode": 1,
       "released": "1997-07-27T00:00:00.000Z", "overview": "Colonel O'Neill kehrt durch das Sternentor zurück.",
       "thumbnail": "https://artworks.thetvdb.com/banners/episodes/72449/7497869.jpg", "runtime": 97,
       "available": true, "tvdb_id": 7497869},
      {"id": "tt0118480:tvdb:85752", "title": "Der Feind in seinem Körper", "season": 1, "episode": 2,
       "released": "1997-08-01T00:00:00.000Z", "overview": "Kawalsky trägt einen Goa'uld in sich.",
       "thumbnail": "https://artworks.thetvdb.com/banners/episodes/72449/85752.jpg", "runtime": 44,
       "available": true, "tvdb_id": 85752, "aired_season": 1, "aired_episode": 3},
      {"id": "tt0118480:tvdb:85753", "title": "Emancipation", "season": 1, "episode": 3,
       "released": "1997-08-08T00:00:00.000Z", "overview": "Carter is kidnapped.",
       "thumbnail": "https://artworks.thetvdb.com/banners/episodes/72449/85753.jpg", "runtime": 44,
       "available": false, "tvdb_id": 85753, "aired_season": 1, "aired_episode": 4}
    ],
    "behaviorHints": {"tivio": {"order": "dvd", "order_source": "auto",
      "attribution": "Daten von TheTVDB.com", "attribution_url": "https://thetvdb.com"}}
  }
}
```

The title and overview texts here come from a test fixture. Episode `7497869`
(the double pilot) exists only in DVD order and has no `aired_*` fields.

## Video id grammar

```
video id   = series id ":tvdb:" tvdb episode id
           | series id ":tmdb:" tmdb episode id     (Part C, TMDB lists)
series id  = "tt" digits | "tvdb:" digits | "tmdb:" digits   (tmdb: since Part C)
```

Examples: `tt0118480:tvdb:7497869`, `tvdb:72449:tvdb:7497869`,
`tmdb:4629:tvdb:7497869`, `tt0118480:tmdb:334079`. The series part
is the id the app asked `meta` for. A video id never changes its meaning with
the order or the sender.

## Stream ids

- **New:** `GET /addon/{key}/stream/series/{video id}.json`. Tivio resolves the
  episode in every source in that source's own numbering and lists the hits of
  all sources together. Jellyfin and Plex match by the TVDB episode id first;
  Xtream uses TMDB numbers mapped by air date (central TMDB key). If that
  mapping is unclear or TMDB fails, there is **no** Xtream stream (no stream
  beats a wrong one); aired numbers are used only when no TMDB mapping is
  possible at all.
- Stream pages by video id keep the **request** entries (Sonarr): the request
  itself uses the aired numbers (Sonarr counts that way), the labels
  (“Request episode 2”, “Request season 1”, also the `label` of the request
  status) name the numbers of the order `meta` shows the series in. When
  `meta` shows the episode in another season than the aired one, there is
  no season entry (it would request another season than it names); only the
  episode entry remains. Example SG-1 in DVD order: DVD S1E2 (aired S1E3) is
  “Request episode 2” / “Request season 1”; the TVDB special aired S0E7,
  shown as DVD S10E21, has only “Request episode 21” and requests S0E7 from
  Sonarr. For episodes that exist only in DVD or absolute order there are
  none.
- An empty list while a lookup was cut off because it took too long (TVDB,
  TMDB or a source too slow, for example right after a server restart), or
  while the server's database was briefly unavailable, is **503** with
  `Retry-After: <seconds>` (currently 5) and an empty body, not
  `{"streams": []}`: show a loading state, wait `Retry-After` seconds and ask
  once more; only if that fails again show “no streams”. A source that is
  down or misconfigured (known as failing) answers an empty list; a source
  that stops answering in time gives 503. Other Stremio
  clients show an add-on error on 503 (as for `meta`). See
  [Stream failures](/Tivio/reference/app-contract-teil-c/#stream-failures).
- **Old:** `tt…:S:E` stays as before and always means the aired order. It is
  not reinterpreted.
- Not valid: `tvdb:<series>` without `:tvdb:<episode>`. (`tmdb:…:tvdb:…` is
  valid since Part C.)

## Watched and progress sync

All functions are called as the signed-in user over the sync API.

- `sync_push_watched_items(p_items jsonb, p_profile_id integer DEFAULT 1)`
  (also with an additional `p_origin_client_id text`). Item:
  `{content_id, content_type, title, season, episode, watched_at, video_id?}`.
  With `video_id` an entry is unique by (`content_id`, `video_id`); without it,
  by the numbers as before. The numbers of an entry with `video_id` are
  updated by a later push.
- `sync_pull_watched_items(p_profile_id integer DEFAULT 1, p_page integer DEFAULT 1, p_page_size integer DEFAULT 100000)`
  returns `SETOF watched_items`; rows now end with `video_id`.
- `sync_pull_watched_items_delta`
  `(p_profile_id integer DEFAULT 1, p_since_event_id bigint DEFAULT 0, p_limit integer DEFAULT 1000)`
  returns `TABLE(event_id bigint, operation text, content_id text, content_type text, title text, season integer, episode integer, watched_at bigint, video_id text)`.
- `sync_delete_watched_items(p_keys jsonb, p_profile_id integer DEFAULT 0)`
  (also with an additional `p_origin_client_id text`):
  key `{content_id, season?, episode?, video_id?}`. With `video_id` it
  deletes exactly that entry. Without it, it deletes by numbers **only
  entries without `video_id`** (numbers can name another episode in another
  order); an entry with `video_id` stays. New apps delete with `video_id`.
- `video_id` (push and delete) counts only as a fixed episode id
  (`tt<digits>:tvdb:<digits>` or `tvdb:<digits>:tvdb:<digits>`, surrounding
  spaces removed; since Part C any of `tt…`, `tvdb:…`, `tmdb:…` followed by
  `:tvdb:<digits>` or `:tmdb:<digits>`, see
  [Watched and progress](/Tivio/reference/app-contract-teil-c/#watched-and-progress)). Anything else is treated as missing: a push stores the
  entry by its numbers, a delete key deletes by numbers as above.
- **Progress:** the app stores the video id in the progress entry's
  `video_id`. When the progress completes (90 %), Tivio creates the watched
  entry with exactly that id.
- The account backup contains `video_id` of watched entries; older backups
  without it restore with `NULL`.
- Entries of old apps without `video_id` are **not merged** with entries that
  have one, as numbers of old apps may belong to another order. Both can
  exist side by side.

The Tivio web pages for progress and watched show title and number from
Tivio's cached `meta` for entries with a video id (Part C: not yet for
`:tmdb:` ids).

## Attribution (required)

The app must show the note from `behaviorHints.tivio.attribution`, linked to
`attribution_url`, on the series page (TheTVDB licence). Part C: for TMDB
lists (`order: "tmdb"`) the note is “Daten von TMDB” (TMDB licence); show
whichever comes.

## Rules for the app

1. For series, ask Tivio's `meta` before every other `meta` add-on. On 404,
   use the next one. On 503, wait `Retry-After` seconds (show a loading
   state) and ask once more; use the next one only if that fails too.
2. With Tivio's `meta`, do **not** overwrite or add episodes from TMDB. The
   series header may still be enriched.
3. Use `video.id` for everything: play, continue watching, progress
   (`video_id`), watched (`video_id`).
4. Find the next episode by the order of `videos[]`, not by calculating
   numbers.
5. Show `season`/`episode` as given; do not recalculate them.
6. Show episodes with `available: false` as not available; they can be
   requested, and the flag may be a few hours old.
7. Trakt (optional): report an episode by `tvdb_id`, or by `aired_season` and
   `aired_episode` when present; both are optional. TMDB lists have neither.
8. Show the attribution (TheTVDB or TMDB).
